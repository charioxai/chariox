//! Device poll capability negotiation with pre-denial Cloud servers.

use super::gate::{run_cloud_ureq_with_429_retry, CloudHttpPriority, CloudHttpRequestOptions};
use super::http::{
    cloud_status_error, cloud_transport_error, decode_cloud_response, CLOUD_API_REQUEST_TIMEOUT,
};
use super::CloudDevicePollResponse;
use crate::error::DaemonError;

pub async fn post_cloud_device_poll(
    api_url: String,
    device_code: String,
    supports_access_denied: bool,
) -> Result<CloudDevicePollResponse, DaemonError> {
    let legacy_body = serde_json::json!({ "deviceCode": device_code });
    let mut body = legacy_body.clone();
    if supports_access_denied {
        body["supportsAccessDenied"] = serde_json::json!(true);
    }
    let url = format!("{api_url}/auth/device/poll");
    let coalesce_key = format!("/auth/device/poll:{device_code}");
    let options = CloudHttpRequestOptions::with_priority(CloudHttpPriority::Background)
        .with_coalesce_key(Some(&coalesce_key));
    let serialized = body.to_string();
    let url_for_first = url.clone();
    let first = run_cloud_ureq_with_429_retry(&url, options, "cloud relay request", move || {
        crate::outbound_dial::agent_builder()
            .timeout(CLOUD_API_REQUEST_TIMEOUT)
            .build()
            .post(&url_for_first)
            .set("content-type", "application/json")
            .send_string(&serialized)
            .map_err(Box::new)
    })
    .await?;

    let response = match first {
        Err(error) if supports_access_denied && matches!(*error, ureq::Error::Status(400, _)) => {
            let ureq::Error::Status(400, response) = *error else {
                unreachable!()
            };
            let payload = response.into_string().unwrap_or_default();
            let error = serde_json::from_str::<serde_json::Value>(&payload).unwrap_or_default();
            // Legacy Cloud does not identify the rejected field. Only its
            // canonical schema rejection permits one retry without it.
            if error["error"]["code"] == "invalid_request"
                && error["error"]["message"] == "Request validation failed"
            {
                let legacy_serialized = legacy_body.to_string();
                let url_for_retry = url.clone();
                run_cloud_ureq_with_429_retry(&url, options, "cloud relay request", move || {
                    crate::outbound_dial::agent_builder()
                        .timeout(CLOUD_API_REQUEST_TIMEOUT)
                        .build()
                        .post(&url_for_retry)
                        .set("content-type", "application/json")
                        .send_string(&legacy_serialized)
                        .map_err(Box::new)
                })
                .await?
                .map_err(|e| cloud_transport_error(*e))?
            } else {
                return Err(cloud_status_error(400, payload));
            }
        }
        result => result.map_err(|e| cloud_transport_error(*e))?,
    };
    decode_cloud_response(response)
}
