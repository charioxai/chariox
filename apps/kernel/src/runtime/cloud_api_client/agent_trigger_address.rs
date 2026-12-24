use super::http::{decode_cloud_response, post_with_kernel_enrollment};
use crate::config::PersistedCloudRelayProfile;
use crate::error::DaemonError;

#[derive(serde::Deserialize)]
struct Address {
    url: String,
}

/// Tells Cloud where a trigger's public address leads and whether strangers may open it. The
/// answer is the address, the same one every time.
pub(crate) async fn set_agent_trigger_address(
    profile: PersistedCloudRelayProfile,
    session_id: String,
    agent_id: String,
    trigger_id: String,
    open: bool,
) -> Result<String, DaemonError> {
    tokio::task::spawn_blocking(move || {
        let response = post_with_kernel_enrollment(
            &profile,
            "/v1/agent-trigger-addresses",
            &serde_json::json!({"session_id": session_id, "agent_id": agent_id,
                "trigger_id": trigger_id, "open_to_everybody": open}),
        )?;
        let address: Address = decode_cloud_response(response)?;
        web_address(&address.url).ok_or_else(|| unusable("Cloud answered without a web address"))
    })
    .await
    .map_err(|error| unusable(&error.to_string()))?
}

/// The owner copies it and gives it away, so it is a plain web address or none.
fn web_address(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    let here = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    let plain = url.username().is_empty() && url.password().is_none() && raw.len() <= 512;
    (plain
        && url.host_str().is_some()
        && (url.scheme() == "https" || url.scheme() == "http" && here))
        .then(|| url.to_string())
}

fn unusable(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "public address",
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_plain_web_address_is_shown_to_the_owner() {
        let kept = "https://cloud.example/agent-triggers/desk/";
        assert_eq!(super::web_address(kept).as_deref(), Some(kept));
        assert!(super::web_address("http://127.0.0.1:4310/agent-triggers/desk/").is_some());
        for refused in [
            "http://cloud.example/agent-triggers/desk/",
            "javascript:alert(1)",
            "https://name:word@cloud.example/",
            "/agent-triggers/desk/",
            "",
        ] {
            assert_eq!(super::web_address(refused), None, "{refused}");
        }
        assert_eq!(
            super::web_address(&format!("https://a.example/{}", "x".repeat(512))),
            None
        );
    }
}
