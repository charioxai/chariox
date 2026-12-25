//! HTTP transport below the existing worker broker. This module does not mint
//! installation grants, connection credentials or critical-operation receipts.
pub mod account;
pub mod broker;
pub mod decode;
pub mod dns;
pub mod encode;
#[cfg(any(test, feature = "test-support"))]
pub mod fixture;
pub mod graphql;
pub mod image_load;
pub mod limits;
pub mod policy;
pub mod redirect_log;
pub mod streams;
pub mod transport;
#[cfg(any(test, feature = "test-support"))]
pub use account::FixtureVault;
pub use account::KernelAccountVault;
pub use broker::{AppHttpBroker, HttpContext};
pub use limits::HttpLimits;
pub use streams::HttpJob;

use thiserror::Error;

pub const MAX_STREAMS_PER_INSTALLATION: usize = 4;
pub const MAX_STREAMS_PER_KERNEL: usize = 32;
pub const CHUNK_BYTES: usize = 64 * 1024;
pub const MAX_REQUEST_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;
pub const STREAM_LIFETIME: std::time::Duration = std::time::Duration::from_secs(3600);
pub const NETWORK_INACTIVITY: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum HttpError {
    #[error("app_http_invalid_request")]
    Invalid,
    #[error("app_http_destination_denied")]
    Destination,
    #[error("app_http_connection_authority_unavailable")]
    ConnectionAuthority,
    #[error("app_http_protected_effect_unavailable")]
    ProtectedEffect,
    /// A credentialed destination was called without an account.
    #[error("app_http_account_required")]
    AccountRequired,
    /// The account is not bound for this installation and credential label.
    #[error("app_http_account_unknown")]
    AccountUnknown,
    /// Not a method and path of the signed route table.
    #[error("app_http_route_not_declared")]
    RouteNotDeclared,
    /// The route needs more authority than the owner gave the account.
    #[error("app_http_account_not_allowed")]
    AccountNotAllowed,
    /// The account's Vault entry could not be read.
    #[error("app_http_account_unavailable")]
    AccountUnavailable,
    #[error("app_http_validation_required")]
    ValidationRequired,
    #[error("app_http_provenance")]
    Provenance,
    #[error("app_http_limit")]
    Limit,
    #[error("app_http_cancelled")]
    Cancelled,
    #[error("app_http_deadline")]
    Deadline,
    #[error("app_http_network_failure")]
    Network,
    #[error("app_http_tls_failure")]
    Tls,
    #[error("app_http_busy")]
    Busy,
    /// A protected effect was sent, and its reply was lost: it may have
    /// taken effect.
    #[error("app_http_outcome_uncertain")]
    OutcomeUncertain,
    /// A redirect's legs could not be put on the App log, so it was not followed.
    #[error("app_http_redirect_unrecorded")]
    RedirectUnrecorded,
    /// An account's answer was not UTF-8 text, so it could not be filtered.
    #[error("app_http_answer_not_text")]
    AnswerNotText,
}
type Result<T> = std::result::Result<T, HttpError>;

fn stopped(signal: &tokio::sync::watch::Receiver<bool>) -> bool {
    *signal.borrow() || signal.has_changed().is_err()
}
async fn cancelled(signal: &mut tokio::sync::watch::Receiver<bool>) {
    while !stopped(signal) {
        if signal.changed().await.is_err() {
            return;
        }
    }
}
