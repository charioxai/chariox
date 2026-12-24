//! Account-paired client tokens use the linked operator session.

use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;

use super::{
    issue_cloud_runtime_token, CloudRuntimeTokenRequestOptions, CloudRuntimeTokenResponse,
};

pub async fn issue_cloud_account_client_runtime_token(
    profile: &PersistedCloudRelayProfile,
    subject: &str,
    options: CloudRuntimeTokenRequestOptions,
) -> Result<CloudRuntimeTokenResponse, DaemonError> {
    if profile
        .cloud_session_token
        .as_deref()
        .is_none_or(|token| token.trim().is_empty())
    {
        return Err(DaemonError::LocalTransport {
            operation: "issue cloud account client relay token",
            message: "account client relay token requires an authenticated Cloud session".into(),
        });
    }
    let mut session_profile = profile.clone();
    session_profile.machine_credential = None;
    issue_cloud_runtime_token(&session_profile, subject, "client", options).await
}

