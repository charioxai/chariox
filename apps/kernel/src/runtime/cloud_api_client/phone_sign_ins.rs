//! The devices the person signed in with a phone, as every machine of the person asks the
//! connected service about them: what to tell in the Inbox, and ending one.
use super::http::{
    cloud_transport_error, decode_cloud_response, post_with_kernel_enrollment,
    CLOUD_API_REQUEST_TIMEOUT,
};
use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use serde::Deserialize;

/// What the person has not yet read on any of their machines.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum PhoneSignInNotice {
    /// A device was signed in with a phone.
    #[serde(rename_all = "camelCase")]
    SignedIn {
        id: String,
        device: String,
        /// The town; none when it is not known.
        place: Option<String>,
        phone_name: String,
        signed_in_at: String,
    },
    /// A phone may now sign in other devices.
    #[serde(rename_all = "camelCase")]
    PhoneAllowed {
        id: String,
        phone_name: String,
        allowed_at: String,
    },
}

#[derive(Deserialize)]
struct Notices {
    notices: Vec<PhoneSignInNotice>,
}

pub(crate) async fn read_phone_sign_in_notices(
    profile: PersistedCloudRelayProfile,
) -> Result<Vec<PhoneSignInNotice>, DaemonError> {
    blocking(move || {
        let credential = profile.kernel_credential.as_deref().unwrap_or_default();
        let response = crate::outbound_dial::agent_builder()
            .timeout(CLOUD_API_REQUEST_TIMEOUT)
            .redirects(0)
            .build()
            .get(&format!("{}/v1/phone-sign-ins/notices", profile.api_url))
            .set("x-chariox-kernel-credential", credential)
            .call()
            .map_err(cloud_transport_error)?;
        Ok(decode_cloud_response::<Notices>(response)?.notices)
    })
    .await
}

/// The person dismissed this notice here, so it leaves their other machines too.
pub(crate) async fn clear_phone_sign_in_notice(
    profile: PersistedCloudRelayProfile,
    kind: &'static str,
    id: String,
) -> Result<(), DaemonError> {
    blocking(move || {
        post_with_kernel_enrollment(
            &profile,
            "/v1/phone-sign-ins/notices/clear",
            &serde_json::json!({ "kind": kind, "id": id }),
        )
        .map(drop)
    })
    .await
}

/// Signs the device out. One that is signed out already stays so.
pub(crate) async fn end_phone_sign_in(
    profile: PersistedCloudRelayProfile,
    sign_in_id: String,
) -> Result<(), DaemonError> {
    blocking(move || {
        post_with_kernel_enrollment(
            &profile,
            "/v1/phone-sign-ins/end",
            &serde_json::json!({ "signInId": sign_in_id }),
        )
        .map(drop)
    })
    .await
}

async fn blocking<T: Send + 'static>(
    request: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
) -> Result<T, DaemonError> {
    tokio::task::spawn_blocking(request)
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "phone sign-ins",
            message: error.to_string(),
        })?
}
