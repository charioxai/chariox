use std::io::Read;
use std::time::Duration;

use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::error::DaemonError;

use super::context_plan::ManagedKernelContextPlan;
use super::runtime_identity::ManagedKernelRuntimeIdentityReport;

const MAX_RESPONSE_BYTES: u64 = 96 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExchangeRequest {
    pub token: String,
    pub environment_id: String,
    pub machine_id: String,
    pub kernel_id: String,
    pub relay_public_key: String,
    pub runtime_release_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExchangeResponse {
    pub environment_id: String,
    pub kernel_id: String,
    #[serde(default)]
    pub generation: Option<u64>,
    pub runtime_release_digest: String,
    #[serde(default)]
    pub managed_repository_root: Option<String>,
    pub context_plan: ManagedKernelContextPlan,
    pub cloud_relay: ManagedCloudRelayProfile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManagedCloudRelayProfile {
    pub api_url: String,
    pub email: String,
    pub account_id: String,
    pub user_id: String,
    pub account_slug: String,
    pub realm_id: String,
    pub relay_url: String,
    pub issuer_id: String,
    pub machine_id: String,
    pub machine_credential: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmRequest {
    pub token: String,
    pub environment_id: String,
    pub machine_id: String,
    pub machine_credential: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmation_evidence: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfirmResponse {
    pub confirmed: bool,
    pub observed_state: String,
    #[serde(default)]
    pub managed_repository_root: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeIdentityReportResponse {
    pub accepted: bool,
    pub environment_id: String,
    pub generation: u64,
    pub observed_at: String,
}

pub trait BootstrapCloudClient {
    fn exchange(
        &self,
        api_url: &str,
        request: &ExchangeRequest,
    ) -> Result<ExchangeResponse, DaemonError>;
    fn confirm(
        &self,
        api_url: &str,
        request: &ConfirmRequest,
    ) -> Result<ConfirmResponse, DaemonError>;
    fn report_runtime_identity(
        &self,
        api_url: &str,
        request: &ManagedKernelRuntimeIdentityReport,
    ) -> Result<RuntimeIdentityReportResponse, DaemonError>;
}

pub struct HttpBootstrapCloudClient {
    agent: ureq::Agent,
}

impl Default for HttpBootstrapCloudClient {
    fn default() -> Self {
        Self {
            agent: crate::outbound_dial::agent_builder()
                .timeout(Duration::from_secs(20))
                .build(),
        }
    }
}

impl BootstrapCloudClient for HttpBootstrapCloudClient {
    fn exchange(
        &self,
        api_url: &str,
        request: &ExchangeRequest,
    ) -> Result<ExchangeResponse, DaemonError> {
        self.post_managed(api_url, "/v1/kernels/bootstrap/exchange", request)
    }

    fn confirm(
        &self,
        api_url: &str,
        request: &ConfirmRequest,
    ) -> Result<ConfirmResponse, DaemonError> {
        self.post_managed(api_url, "/v1/kernels/bootstrap/confirm", request)
    }

    fn report_runtime_identity(
        &self,
        api_url: &str,
        request: &ManagedKernelRuntimeIdentityReport,
    ) -> Result<RuntimeIdentityReportResponse, DaemonError> {
        self.post_managed(api_url, "/v1/kernels/runtime-identity", request)
    }
}

impl HttpBootstrapCloudClient {
    pub fn post_managed<T: DeserializeOwned>(
        &self,
        api_url: &str,
        path: &str,
        request: &impl Serialize,
    ) -> Result<T, DaemonError> {
        self.post(api_url, path, request)
            .map_err(|error| match error {
                PostError::Rejected => cloud_error("Cloud bootstrap request was rejected"),
                PostError::Failure(error) => error,
            })
    }

    fn post<T: DeserializeOwned>(
        &self,
        api_url: &str,
        path: &str,
        request: &impl Serialize,
    ) -> Result<T, PostError> {
        let body = serde_json::to_string(request)
            .map_err(|error| PostError::Failure(cloud_error(error.to_string())))?;
        let url = format!("{api_url}{path}");
        let response = crate::runtime::cloud_api_client::run_cloud_ureq_blocking_with_429_retry(
            &url,
            crate::runtime::cloud_api_client::CloudHttpPriority::Immediate,
            Duration::from_secs(20),
            "managed kernel Cloud bootstrap",
            |io_budget| {
                self.agent
                    .post(&url)
                    .timeout(io_budget)
                    .set("content-type", "application/json")
                    .send_string(&body)
                    .map_err(Box::new)
            },
        )
        .map_err(PostError::Failure)?
        .map_err(|e| map_http_error(*e))?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| PostError::Failure(cloud_error(error.to_string())))?;
        if bytes.len() as u64 > MAX_RESPONSE_BYTES {
            return Err(PostError::Failure(cloud_error(
                "Cloud bootstrap response is too large",
            )));
        }
        serde_json::from_slice(&bytes)
            .map_err(|error| PostError::Failure(cloud_error(error.to_string())))
    }
}

enum PostError {
    Rejected,
    Failure(DaemonError),
}

fn map_http_error(error: ureq::Error) -> PostError {
    match error {
        ureq::Error::Status(400 | 401 | 403 | 409 | 410 | 422, _) => PostError::Rejected,
        ureq::Error::Status(status, _) => PostError::Failure(cloud_error(format!(
            "Cloud bootstrap request failed with HTTP {status}"
        ))),
        ureq::Error::Transport(error) => PostError::Failure(cloud_error(error.to_string())),
    }
}

fn cloud_error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "managed kernel Cloud bootstrap",
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{ConfirmRequest, ManagedKernelRuntimeIdentityReport};

    // The file is Cloud's own exchange answer; Cloud checks its real answer against the same file,
    // and the answer type refuses fields it does not know.
    #[test]
    fn the_exchange_answer_cloud_sends_decodes() {
        let answer: super::ExchangeResponse = serde_json::from_str(include_str!(
            "../../../tests/cloud-contract/managed-bootstrap-exchange-response.json"
        ))
        .unwrap();
        assert_eq!(answer.cloud_relay.machine_id, "managed-machine-1");
        assert_eq!(answer.kernel_id, "managed-kernel-1");
    }

    #[test]
    fn confirmation_and_runtime_identity_wires_match_authority_contract() {
        let evidence = json!({"authority": "sample", "proof": {"device": 42}});
        let confirm = ConfirmRequest {
            token: format!("mkboot_{}", "t".repeat(40)),
            environment_id: "environment-1".to_string(),
            machine_id: "machine-1".to_string(),
            machine_credential: format!("mcred_{}", "x".repeat(40)),
            confirmation_evidence: Some(evidence.clone()),
        };
        assert_eq!(
            serde_json::to_value(confirm).unwrap()["confirmationEvidence"],
            evidence
        );

        let report = ManagedKernelRuntimeIdentityReport {
            environment_id: "environment-1".to_string(),
            machine_id: "machine-1".to_string(),
            kernel_id: "kernel-1".to_string(),
            generation: 4,
            machine_credential: format!("mcred_{}", "x".repeat(40)),
            linux_boot_id: "01234567-89ab-cdef-0123-456789abcdef".to_string(),
            os_machine_id: "a".repeat(32),
            runtime_release_digest: format!("sha256:{}", "b".repeat(64)),
            runtime_source_commit: "c".repeat(40),
            runtime_source_tree: "d".repeat(40),
            observed_at: "2026-09-22T01:02:03.000Z".to_string(),
        };
        assert_eq!(
            serde_json::to_value(report).expect("runtime identity report serializes"),
            json!({
                "environmentId": "environment-1",
                "machineId": "machine-1",
                "kernelId": "kernel-1",
                "generation": 4,
                "machineCredential": format!("mcred_{}", "x".repeat(40)),
                "linuxBootId": "01234567-89ab-cdef-0123-456789abcdef",
                "osMachineId": "a".repeat(32),
                "runtimeReleaseDigest": format!("sha256:{}", "b".repeat(64)),
                "runtimeSourceCommit": "c".repeat(40),
                "runtimeSourceTree": "d".repeat(40),
                "observedAt": "2026-09-22T01:02:03.000Z",
            })
        );
    }
}
