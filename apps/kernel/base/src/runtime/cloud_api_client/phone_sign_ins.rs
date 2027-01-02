//! The devices the person signed in with a phone, as every machine of the person asks the
//! connected service about them: what to tell in the Inbox, and ending one.
use super::gate::{
    run_cloud_ureq_with_429_retry, CloudHttpAcquireError, CloudHttpPriority,
    CloudHttpRequestOptions,
};
use super::http::{
    cloud_api_error_code, cloud_api_error_message, cloud_transport_error, cloud_url_component,
    decode_cloud_response, post_with_kernel_enrollment, CLOUD_API_REQUEST_TIMEOUT,
};
use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;
use crate::local::{SignInsPermission, SignedInDevice, WaitingDevice};
use serde::Deserialize;

/// What the person has not yet read on any of their machines.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PhoneSignInNotice {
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

pub async fn read_phone_sign_in_notices(
    profile: PersistedCloudRelayProfile,
) -> Result<Vec<PhoneSignInNotice>, DaemonError> {
    let url = format!("{}/v1/phone-sign-ins/notices", profile.api_url);
    let credential = profile.kernel_credential.clone().unwrap_or_default();
    let url_for_req = url.clone();
    match run_cloud_ureq_with_429_retry(
        &url,
        CloudHttpRequestOptions::for_path("/v1/phone-sign-ins/notices"),
        "phone sign-in notices",
        move || {
            crate::outbound_dial::agent_builder()
                .timeout(CLOUD_API_REQUEST_TIMEOUT)
                .redirects(0)
                .build()
                .get(&url_for_req)
                .set("x-chariox-kernel-credential", &credential)
                .call()
                .map_err(Box::new)
        },
        |result| {
            let response = result.map_err(|e| cloud_transport_error(*e))?;
            Ok(decode_cloud_response::<Notices>(response)?.notices)
        },
    )
    .await
    {
        Ok(result) => result,
        Err(DaemonError::LocalTransport { message, .. })
            if message
                == CloudHttpAcquireError::Superseded
                    .into_daemon_error("phone sign-in notices")
                    .to_string()
                || message.contains("superseded by a newer periodic Cloud request") =>
        {
            Ok(Vec::new())
        }
        Err(error) => Err(error),
    }
}

/// The person dismissed this notice here, so it leaves their other machines too.
pub async fn clear_phone_sign_in_notice(
    profile: PersistedCloudRelayProfile,
    kind: &'static str,
    id: String,
) -> Result<(), DaemonError> {
    post_with_kernel_enrollment(
        &profile,
        "/v1/phone-sign-ins/notices/clear",
        &serde_json::json!({ "kind": kind, "id": id }),
    )
    .await
    .map(drop)
}

/// Signs the device out. One that is signed out already stays so.
pub async fn end_phone_sign_in(
    profile: PersistedCloudRelayProfile,
    sign_in_id: String,
) -> Result<(), DaemonError> {
    post_with_kernel_enrollment(
        &profile,
        "/v1/phone-sign-ins/end",
        &serde_json::json!({ "signInId": sign_in_id }),
    )
    .await
    .map(drop)
}

/// Whether this phone may sign in other devices, and the devices that are signed in.
pub async fn read_phone_signing_in(
    profile: PersistedCloudRelayProfile,
) -> Result<(SignInsPermission, Vec<SignedInDevice>), DaemonError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SignIn {
        id: String,
        device: String,
        place: Option<String>,
        phone_name: String,
        signed_in_at: String,
        expires_at: String,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct State {
        permission: SignInsPermission,
        sign_ins: Vec<SignIn>,
    }
    let state: State = ask_at_the_phone(profile, "/v1/phone-sign-ins".into(), None).await?;
    let devices = state.sign_ins.into_iter().map(|sign_in| SignedInDevice {
        id: sign_in.id,
        device: sign_in.device,
        place: sign_in.place,
        phone_name: sign_in.phone_name,
        signed_in_at: sign_in.signed_in_at,
        expires_at: sign_in.expires_at,
    });
    Ok((state.permission, devices.collect()))
}

/// The device that waits with this code.
pub async fn show_phone_code(
    profile: PersistedCloudRelayProfile,
    code: &str,
) -> Result<WaitingDevice, DaemonError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Waiting {
        user_code: String,
        device: String,
        place: Option<String>,
        requested_at: String,
        expires_at: String,
        signed_in_for_days: u32,
        approved: bool,
    }
    let path = format!(
        "/v1/phone-sign-ins/code?userCode={}",
        cloud_url_component(code)
    );
    let waiting: Waiting = ask_at_the_phone(profile, path, None).await?;
    Ok(WaitingDevice {
        code: waiting.user_code,
        device: waiting.device,
        place: waiting.place,
        requested_at: waiting.requested_at,
        expires_at: waiting.expires_at,
        signed_in_for_days: waiting.signed_in_for_days,
        approved: waiting.approved,
    })
}

/// Signs the device that waits with this code in, or turns it away. Answers what device it is.
pub async fn decide_phone_code(
    profile: PersistedCloudRelayProfile,
    code: &str,
    approve: bool,
) -> Result<String, DaemonError> {
    #[derive(Deserialize)]
    struct Decided {
        device: String,
    }
    let decision = if approve { "approve" } else { "refuse" };
    let body = serde_json::json!({ "userCode": code, "decision": decision });
    let decided: Decided =
        ask_at_the_phone(profile, "/v1/phone-sign-ins/code".into(), Some(body)).await?;
    Ok(decided.device)
}

pub async fn set_phone_permission(
    profile: PersistedCloudRelayProfile,
    allowed: bool,
) -> Result<(), DaemonError> {
    let body = serde_json::json!({ "allowed": allowed });
    let path = "/v1/phone-sign-ins/permission".into();
    ask_at_the_phone::<serde_json::Value>(profile, path, Some(body))
        .await
        .map(drop)
}

/// Signs one device out from the phone's own page.
pub async fn sign_out_at_the_phone(
    profile: PersistedCloudRelayProfile,
    sign_in_id: &str,
) -> Result<(), DaemonError> {
    let body = serde_json::json!({ "signInId": sign_in_id });
    let path = "/v1/phone-sign-ins/end".into();
    ask_at_the_phone::<serde::de::IgnoredAny>(profile, path, Some(body))
        .await
        .map(drop)
}

/// One request of the person at the phone's screen: a change when it has a `body`. Every way it can
/// fail is a sentence for that person.
async fn ask_at_the_phone<T: serde::de::DeserializeOwned + Send + 'static>(
    profile: PersistedCloudRelayProfile,
    path: String,
    body: Option<serde_json::Value>,
) -> Result<T, DaemonError> {
    let changes = body.is_some();
    let url = format!("{}{path}", profile.api_url);
    let credential = profile.kernel_credential.clone().unwrap_or_default();
    let serialized_body = body.map(|value| value.to_string());
    let url_for_req = url.clone();
    run_cloud_ureq_with_429_retry(
        &url,
        CloudHttpRequestOptions::with_priority(CloudHttpPriority::Immediate),
        "phone sign-in",
        move || {
            let agent = crate::outbound_dial::agent_builder()
                .timeout(CLOUD_API_REQUEST_TIMEOUT)
                .redirects(0)
                .build();
            match &serialized_body {
                None => agent
                    .get(&url_for_req)
                    .set("x-chariox-kernel-credential", &credential)
                    .call(),
                Some(serialized) => agent
                    .post(&url_for_req)
                    .set("x-chariox-kernel-credential", &credential)
                    .set("content-type", "application/json")
                    .send_string(serialized),
            }
            .map_err(Box::new)
        },
        move |answer| {
            let response = answer.map_err(|error| told_at_the_phone(*error, changes))?;
            let text = response.into_string().map_err(|_| broken_off(changes))?;
            // A change without an answer body says so with 204.
            let text = if text.is_empty() { "null" } else { &text };
            serde_json::from_str(text).map_err(|_| match changes {
                true => broken_off(true),
                false => DaemonError::MachineRequest {
                    code: "sign_ins_not_understood".into(),
                    message: "This phone does not understand our server's answer. Nothing was approved. Update Chariox on this phone.".into(),
                },
            })
        },
    )
    .await
    .map_err(|_| broken_off(changes))?
}

fn told_at_the_phone(error: ureq::Error, changes: bool) -> DaemonError {
    use ureq::ErrorKind;
    match error {
        ureq::Error::Status(status @ 400..=499, response) => {
            let body = response.into_string().unwrap_or_default();
            DaemonError::MachineRequest {
                code: cloud_api_error_code(&body).unwrap_or_else(|| "sign_ins_refused".into()),
                message: cloud_api_error_message(&body).unwrap_or_else(|| {
                    format!("Our server refused this ({status}). Nothing was approved.")
                }),
            }
        }
        ureq::Error::Transport(error)
            if matches!(error.kind(), ErrorKind::Dns | ErrorKind::ConnectionFailed) =>
        {
            broken_off(false)
        }
        ureq::Error::Status(..) if !changes => DaemonError::MachineRequest {
            code: "sign_ins_server_down".into(),
            message: "Our server does not answer right now. Nothing was approved.".into(),
        },
        _ => broken_off(changes),
    }
}

/// No usable answer: a change may have happened, anything else did not.
fn broken_off(changes: bool) -> DaemonError {
    let (code, message) = match changes {
        true => ("sign_ins_unsure", "We don't know yet if it worked."),
        false => ("sign_ins_offline", "No internet. Nothing was approved."),
    };
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}
