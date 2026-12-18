#[cfg(test)]
use crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;
use std::fs::{File, OpenOptions};
use std::future::Future;
use std::io::{Read, Seek, SeekFrom};
#[cfg(test)]
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use chariox_relay::protocol::ClientTarget;
use rand::RngCore;
use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::managed_context::package::{
    ManagedContextPackageExportResult, ManagedContextPlanBinding,
};
use crate::transport::relay_client::{
    send_peer_request_to_known_kernel_via_relay, RelayClientState,
};
use crate::transport::relay_peer::{
    RelayManagedContextCapability, RelayManagedContextChunk, RelayManagedContextImportReceipt,
    RelayManagedContextTransferPhase, RelayManagedContextTransferStatus, RelayPeerRequest,
    RelayPeerResponse, MINIMUM_RELAY_PEER_RUNTIME_VERSION,
};

const IMPORT_STATUS_POLL_INTERVAL: Duration = Duration::from_millis(250);
const MAX_IMPORT_STATUS_POLLS: usize = 7_200;
const MAX_OUTBOUND_CHUNK_BYTES: usize = 512 * 1024;
/// A managed machine confirms its enrollment a moment before its relay socket registers, so the
/// first contact waits for the target kernel's presence instead of failing the whole launch.
const TARGET_PRESENCE_POLL: Duration = if cfg!(test) {
    Duration::from_millis(1)
} else {
    Duration::from_secs(2)
};
const MAX_TARGET_PRESENCE_POLLS: usize = 45;

pub(crate) trait ManagedContextPeerTransport: Send + Sync {
    fn send(
        &self,
        request: RelayPeerRequest,
    ) -> Pin<Box<dyn Future<Output = Result<RelayPeerResponse, DaemonError>> + Send + '_>>;
}

#[derive(Clone)]
pub(crate) struct RelayManagedContextPeerTransport {
    config: DaemonConfig,
    relay_state: Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    target_public_key: String,
}

impl RelayManagedContextPeerTransport {
    pub(crate) fn new(
        config: DaemonConfig,
        relay_state: Arc<RwLock<RelayClientState>>,
        target_kernel_id: String,
        target_public_key: String,
    ) -> Self {
        Self {
            config,
            relay_state,
            target: ClientTarget {
                daemon_id: Some(target_kernel_id),
                daemon_alias: None,
            },
            target_public_key,
        }
    }
}

impl ManagedContextPeerTransport for RelayManagedContextPeerTransport {
    fn send(
        &self,
        request: RelayPeerRequest,
    ) -> Pin<Box<dyn Future<Output = Result<RelayPeerResponse, DaemonError>> + Send + '_>> {
        Box::pin(send_peer_request_to_known_kernel_via_relay(
            &self.config,
            &self.relay_state,
            self.target.clone(),
            &self.target_public_key,
            request,
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagedContextOutboundTransferRequest {
    pub plan: ManagedContextPlanBinding,
    pub target_environment_id: String,
    pub target_kernel_id: String,
    pub target_key_thumbprint: String,
    pub package: ManagedContextPackageExportResult,
    pub capability: RelayManagedContextCapability,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManagedContextOutboundTransferResult {
    pub transfer_id: String,
    pub package_sha256: String,
    pub package_size_bytes: u64,
    pub receipt: RelayManagedContextImportReceipt,
}

pub(crate) fn random_managed_context_capability() -> RelayManagedContextCapability {
    let mut bytes = [0_u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    RelayManagedContextCapability::new(
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes),
    )
}

#[cfg(test)]
pub(crate) async fn transfer_managed_context_package(
    transport: &impl ManagedContextPeerTransport,
    request: ManagedContextOutboundTransferRequest,
    observe: impl FnMut(&RelayManagedContextTransferStatus),
) -> Result<ManagedContextOutboundTransferResult, DaemonError> {
    transfer_managed_context_package_with_resume(transport, request, None, |_| Ok(()), observe)
        .await
}

// MP-08/MP-11: private source checkpoint, written before Begin can consume it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ManagedContextOutboundResume {
    pub transfer_id: String,
    pub max_chunk_bytes: usize,
}

pub(crate) async fn transfer_managed_context_package_with_resume(
    transport: &impl ManagedContextPeerTransport,
    request: ManagedContextOutboundTransferRequest,
    resume: Option<ManagedContextOutboundResume>,
    mut remember_transfer: impl FnMut(&ManagedContextOutboundResume) -> Result<(), DaemonError>,
    mut observe: impl FnMut(&RelayManagedContextTransferStatus),
) -> Result<ManagedContextOutboundTransferResult, DaemonError> {
    validate_outbound_request(&request)?;
    let mut package = open_verified_package(&request.package)?;
    let capability = request.capability.clone();
    let (transfer_id, armed_capability, max_chunk_bytes, resumed_status) =
        if let Some(resume) = resume {
            if resume.transfer_id.is_empty()
                || resume.transfer_id.len() > 128
                || resume.max_chunk_bytes == 0
                || resume.max_chunk_bytes > MAX_OUTBOUND_CHUNK_BYTES
            {
                return Err(outbound_error(
                    "invalid managed-context recovery binding",
                    false,
                ));
            }
            let status = get_status(transport, &resume.transfer_id, &capability).await?;
            (
                resume.transfer_id,
                capability.clone(),
                resume.max_chunk_bytes,
                Some(status),
            )
        } else {
            let armed = send_when_target_connected(
                transport,
                RelayPeerRequest::ArmManagedContextImport {
                    destination: request.plan.destination.clone(),
                    plan: request.plan.clone(),
                    target_environment_id: request.target_environment_id,
                    target_kernel_id: request.target_kernel_id,
                    target_key_thumbprint: request.target_key_thumbprint,
                    capability: capability.clone(),
                    archive_sha256: request.package.package_sha256.clone(),
                    archive_size_bytes: request.package.package_size_bytes,
                },
            )
            .await?;
            let (transfer_id, armed_capability, max_chunk_bytes) = match armed {
                RelayPeerResponse::ManagedContextImportArmed {
                    transfer_id,
                    capability,
                    max_chunk_bytes,
                    relay_peer_protocol_version,
                    ..
                } => {
                    if relay_peer_protocol_version < MINIMUM_RELAY_PEER_RUNTIME_VERSION {
                        return Err(outbound_error(
                            "target kernel does not support the selected managed-context protocol",
                            false,
                        ));
                    }
                    if capability != request.capability {
                        return Err(outbound_error(
                            "target kernel returned a different managed-context capability",
                            false,
                        ));
                    }
                    if transfer_id.trim().is_empty()
                        || max_chunk_bytes == 0
                        || max_chunk_bytes > MAX_OUTBOUND_CHUNK_BYTES
                    {
                        return Err(outbound_error(
                            "target kernel returned invalid managed-context upload limits",
                            false,
                        ));
                    }
                    (transfer_id, capability, max_chunk_bytes)
                }
                RelayPeerResponse::ManagedContextImportFailed { code, retryable } => {
                    return Err(target_import_failure(code, retryable));
                }
                response => return Err(unexpected_response("arm", response)),
            };

            remember_transfer(&ManagedContextOutboundResume {
                transfer_id: transfer_id.clone(),
                max_chunk_bytes,
            })?;
            (transfer_id, armed_capability, max_chunk_bytes, None)
        };
    let mut status = match resumed_status {
        Some(status) if status.phase != RelayManagedContextTransferPhase::Armed => status,
        // MP-08: a checkpoint may survive a stop before Begin reaches the target.
        _ => status_response(
            "begin",
            transport
                .send(RelayPeerRequest::BeginManagedContextImport {
                    transfer_id: transfer_id.clone(),
                    capability: armed_capability.clone(),
                })
                .await?,
        )?,
    };
    observe(&status);
    validate_status(&status, &transfer_id, request.package.package_size_bytes)?;

    while status.accepted_bytes < request.package.package_size_bytes {
        if matches!(
            status.phase,
            RelayManagedContextTransferPhase::ReadyToImport
                | RelayManagedContextTransferPhase::Importing
                | RelayManagedContextTransferPhase::Consumed
        ) {
            return Err(outbound_error(
                "target kernel ended upload before accepting the complete package",
                false,
            ));
        }
        let offset = status.accepted_bytes;
        let remaining = request.package.package_size_bytes - offset;
        let chunk_size = usize::try_from(remaining.min(max_chunk_bytes as u64))
            .map_err(|_| outbound_error("managed-context chunk size is invalid", false))?;
        let bytes = read_package_chunk(&mut package, offset, chunk_size)?;
        let next = status_response(
            "upload",
            transport
                .send(RelayPeerRequest::UploadManagedContextChunk {
                    transfer_id: transfer_id.clone(),
                    capability: armed_capability.clone(),
                    offset,
                    chunk_sha256: sha256_hex(&bytes),
                    data_base64: RelayManagedContextChunk::new(
                        base64::engine::general_purpose::STANDARD.encode(bytes),
                    ),
                })
                .await?,
        )?;
        validate_status(&next, &transfer_id, request.package.package_size_bytes)?;
        if next.accepted_bytes <= offset {
            return Err(outbound_error(
                "target kernel did not advance the managed-context upload offset",
                true,
            ));
        }
        status = next;
        observe(&status);
    }

    // MP-08: completed imports are queried, never re-armed or re-finalized.
    if status.phase != RelayManagedContextTransferPhase::Consumed {
        status = match transport
            .send(RelayPeerRequest::FinalizeManagedContextImport {
                transfer_id: transfer_id.clone(),
                capability: armed_capability.clone(),
            })
            .await
        {
            Ok(response) => status_response("finalize", response)?,
            Err(_) => get_status(transport, &transfer_id, &armed_capability).await?,
        };
    }
    observe(&status);
    validate_status(&status, &transfer_id, request.package.package_size_bytes)?;

    for _ in 0..MAX_IMPORT_STATUS_POLLS {
        match status.phase {
            RelayManagedContextTransferPhase::Consumed => {
                let receipt = status.receipt.ok_or_else(|| {
                    outbound_error("target kernel omitted the managed-context receipt", false)
                })?;
                if receipt.transfer_id != transfer_id
                    || receipt.archive_sha256 != request.package.package_sha256
                    || receipt.destination != request.plan.destination
                    || receipt.plan_digest != request.plan.plan_digest
                    || !valid_sha256_hex(&receipt.receipt_sha256)
                {
                    return Err(outbound_error(
                        "target kernel returned a conflicting managed-context receipt",
                        false,
                    ));
                }
                return Ok(ManagedContextOutboundTransferResult {
                    transfer_id,
                    package_sha256: request.package.package_sha256,
                    package_size_bytes: request.package.package_size_bytes,
                    receipt,
                });
            }
            RelayManagedContextTransferPhase::Importing
            | RelayManagedContextTransferPhase::ReadyToImport => {
                tokio::time::sleep(IMPORT_STATUS_POLL_INTERVAL).await;
                status = get_status(transport, &transfer_id, &armed_capability).await?;
                observe(&status);
                validate_status(&status, &transfer_id, request.package.package_size_bytes)?;
            }
            RelayManagedContextTransferPhase::Armed
            | RelayManagedContextTransferPhase::Receiving => {
                return Err(outbound_error(
                    "target kernel regressed after receiving the complete package",
                    true,
                ));
            }
        }
    }
    Err(DaemonError::ManagedContext {
        code: "managed_context_target_stopped",
        operation: "send managed context",
        message: "timed out waiting for the target kernel to import managed context".to_string(),
        retryable: true,
    })
}

/// Arming has no effect on a target that is not connected, so it is safe to repeat until the
/// target registers; any other failure is returned unchanged.
async fn send_when_target_connected(
    transport: &impl ManagedContextPeerTransport,
    request: RelayPeerRequest,
) -> Result<RelayPeerResponse, DaemonError> {
    let mut polls = 0;
    loop {
        match transport.send(request.clone()).await {
            Err(DaemonError::RelayTransport {
                code,
                retryable: true,
                ..
            }) if code == "target_not_connected" && polls < MAX_TARGET_PRESENCE_POLLS => {
                polls += 1;
                tokio::time::sleep(TARGET_PRESENCE_POLL).await;
            }
            result => return result,
        }
    }
}

async fn get_status(
    transport: &impl ManagedContextPeerTransport,
    transfer_id: &str,
    capability: &RelayManagedContextCapability,
) -> Result<RelayManagedContextTransferStatus, DaemonError> {
    status_response(
        "status",
        transport
            .send(RelayPeerRequest::GetManagedContextImportStatus {
                transfer_id: transfer_id.to_string(),
                capability: capability.clone(),
            })
            .await?,
    )
}

fn status_response(
    operation: &'static str,
    response: RelayPeerResponse,
) -> Result<RelayManagedContextTransferStatus, DaemonError> {
    match response {
        RelayPeerResponse::ManagedContextImportStatus { status } => Ok(status),
        RelayPeerResponse::ManagedContextImportFailed { code, retryable } => {
            Err(target_import_failure(code, retryable))
        }
        response => Err(unexpected_response(operation, response)),
    }
}

fn target_import_failure(code: String, retryable: bool) -> DaemonError {
    if code == crate::managed_context::target_vault::TARGET_VAULT_LOCKED {
        return crate::managed_context::target_vault::target_vault_locked();
    }
    DaemonError::ManagedContext {
        code: "target_import_failed",
        operation: "send managed context",
        message: format!("target kernel rejected managed context with `{code}`"),
        retryable,
    }
}

fn validate_outbound_request(
    request: &ManagedContextOutboundTransferRequest,
) -> Result<(), DaemonError> {
    crate::managed_context::owner_managed::validate_destination_binding(
        &request.target_environment_id,
        request.plan.destination.as_ref(),
        &request.target_kernel_id,
    )?;
    if request.plan != request.package.plan
        || request.target_kernel_id.trim().is_empty()
        || request.target_key_thumbprint.len() != 64
        || !request
            .target_key_thumbprint
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || request.package.package_size_bytes == 0
        || request.package.package_path.as_os_str().is_empty()
    {
        return Err(outbound_error(
            "managed-context package and target binding are invalid",
            false,
        ));
    }
    Ok(())
}

fn open_verified_package(package: &ManagedContextPackageExportResult) -> Result<File, DaemonError> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options
        .open(&package.package_path)
        .map_err(|error| outbound_io_error("open managed-context package", error))?;
    let metadata = file
        .metadata()
        .map_err(|error| outbound_io_error("inspect managed-context package", error))?;
    if !metadata.is_file() || metadata.len() != package.package_size_bytes {
        return Err(outbound_error(
            "managed-context package size changed before upload",
            false,
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(outbound_error(
                "managed-context package must not be hard-linked",
                false,
            ));
        }
    }
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| outbound_io_error("hash managed-context package", error))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    if format!("{:x}", hasher.finalize()) != package.package_sha256 {
        return Err(outbound_error(
            "managed-context package digest changed before upload",
            false,
        ));
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|error| outbound_io_error("rewind managed-context package", error))?;
    Ok(file)
}

fn read_package_chunk(file: &mut File, offset: u64, size: usize) -> Result<Vec<u8>, DaemonError> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|error| outbound_io_error("seek managed-context package", error))?;
    let mut bytes = vec![0_u8; size];
    file.read_exact(&mut bytes)
        .map_err(|error| outbound_io_error("read managed-context package", error))?;
    Ok(bytes)
}

fn validate_status(
    status: &RelayManagedContextTransferStatus,
    transfer_id: &str,
    package_size_bytes: u64,
) -> Result<(), DaemonError> {
    if status.transfer_id != transfer_id
        || status.archive_size_bytes != package_size_bytes
        || status.accepted_bytes > package_size_bytes
    {
        return Err(outbound_error(
            "target kernel returned a conflicting managed-context transfer status",
            false,
        ));
    }
    Ok(())
}

fn valid_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn unexpected_response(operation: &'static str, _response: RelayPeerResponse) -> DaemonError {
    outbound_error(
        format!("target kernel returned an unexpected response to {operation}"),
        false,
    )
}

fn outbound_error(message: impl Into<String>, retryable: bool) -> DaemonError {
    DaemonError::ManagedContext {
        code: "managed_context_transfer_failed",
        operation: "send managed context",
        message: message.into(),
        retryable,
    }
}

fn outbound_io_error(operation: &'static str, error: std::io::Error) -> DaemonError {
    DaemonError::ManagedContext {
        code: "managed_context_source_unavailable",
        operation,
        message: error.to_string(),
        retryable: true,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed_context::package::{
        ManagedContextDevelopmentSelection, ManagedContextGitCredentialSelection,
        ManagedContextKernelSelection, ManagedContextPackageDevelopment,
        ManagedContextPackageKernel, ManagedContextProviderAccountSelection,
    };
    use crate::transport::relay_peer::{
        RelayManagedDevelopmentContextImportReceipt, RelayManagedKernelContextImportReceipt,
    };
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct FakeTransport {
        responses: Mutex<VecDeque<Result<RelayPeerResponse, DaemonError>>>,
        requests: Mutex<Vec<RelayPeerRequest>>,
    }

    impl FakeTransport {
        fn new(responses: Vec<Result<RelayPeerResponse, DaemonError>>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                requests: Mutex::new(Vec::new()),
            }
        }

        fn requests(&self) -> Vec<RelayPeerRequest> {
            self.requests.lock().expect("request lock").clone()
        }
    }

    impl ManagedContextPeerTransport for FakeTransport {
        fn send(
            &self,
            request: RelayPeerRequest,
        ) -> Pin<Box<dyn Future<Output = Result<RelayPeerResponse, DaemonError>> + Send + '_>>
        {
            self.requests.lock().expect("request lock").push(request);
            let response = self
                .responses
                .lock()
                .expect("response lock")
                .pop_front()
                .expect("fake response");
            Box::pin(async move { response })
        }
    }

    fn target_not_connected() -> DaemonError {
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "target_not_connected".into(),
            message: "target daemon is not connected".into(),
            retryable: true,
        }
    }

    async fn arm_with_responses(
        responses: Vec<Result<RelayPeerResponse, DaemonError>>,
    ) -> (
        Result<ManagedContextOutboundTransferResult, DaemonError>,
        usize,
    ) {
        let fixture = outbound_fixture(10);
        let fixture_root = fixture.root.clone();
        let transport = FakeTransport::new(responses);
        let result = transfer_managed_context_package_with_resume(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan: fixture.plan,
                target_environment_id: "environment-1".into(),
                target_kernel_id: "target-kernel".into(),
                target_key_thumbprint: "a".repeat(64),
                package: fixture.package,
                capability: RelayManagedContextCapability::new("capability".into()),
            },
            None,
            |_| Ok(()),
            |_| {},
        )
        .await;
        let sent = transport.requests().len();
        std::fs::remove_dir_all(fixture_root).unwrap();
        (result, sent)
    }

    #[tokio::test]
    async fn mp08_arm_waits_for_the_target_kernel_to_connect() {
        let (result, sent) = arm_with_responses(vec![
            Err(target_not_connected()),
            Err(target_not_connected()),
            Ok(RelayPeerResponse::ManagedContextImportFailed {
                code: "invalid_managed_context".into(),
                retryable: false,
            }),
        ])
        .await;
        assert_eq!(sent, 3, "arming must repeat until the target registers");
        assert!(
            !matches!(&result, Err(DaemonError::RelayTransport { .. })),
            "the target's own answer must surface, not the earlier absence: {result:?}"
        );
    }

    #[tokio::test]
    async fn mp08_arm_does_not_repeat_other_transport_failures() {
        let (result, sent) = arm_with_responses(vec![Err(DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "peer_rejected".into(),
            message: "rejected".into(),
            retryable: true,
        })])
        .await;
        assert_eq!(sent, 1);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn mp08_mp11_restart_queries_consumed_transfer_without_rearming() {
        let fixture = outbound_fixture(10);
        let fixture_root = fixture.root.clone();
        let receipt = receipt(&fixture.package.package_sha256, &fixture.plan.plan_digest);
        let transport = FakeTransport::new(vec![Ok(status(
            RelayManagedContextTransferPhase::Consumed,
            10,
            Some(receipt.clone()),
            10,
        ))]);
        let result = transfer_managed_context_package_with_resume(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan: fixture.plan,
                target_environment_id: "environment-1".into(),
                target_kernel_id: "target-kernel".into(),
                target_key_thumbprint: "a".repeat(64),
                package: fixture.package,
                capability: RelayManagedContextCapability::new("capability".into()),
            },
            Some(ManagedContextOutboundResume {
                transfer_id: "transfer-1".into(),
                max_chunk_bytes: 512,
            }),
            |_| panic!("MP-08 completed retry must not arm"),
            |_| {},
        )
        .await
        .expect("MP-08 receipt must recover after source restart");
        assert_eq!(result.receipt, receipt);
        assert!(matches!(
            transport.requests().as_slice(),
            [RelayPeerRequest::GetManagedContextImportStatus { .. }]
        ));
        std::fs::remove_dir_all(fixture_root).unwrap();
    }

    #[tokio::test]
    async fn mp08_mp11_restart_begins_checkpointed_armed_transfer() {
        let fixture = outbound_fixture(10);
        let fixture_root = fixture.root.clone();
        let receipt = receipt(&fixture.package.package_sha256, &fixture.plan.plan_digest);
        let transport = FakeTransport::new(vec![
            Ok(status(RelayManagedContextTransferPhase::Armed, 0, None, 10)),
            Ok(status(
                RelayManagedContextTransferPhase::Receiving,
                0,
                None,
                10,
            )),
            Ok(status(
                RelayManagedContextTransferPhase::ReadyToImport,
                10,
                None,
                10,
            )),
            Ok(status(
                RelayManagedContextTransferPhase::Consumed,
                10,
                Some(receipt),
                10,
            )),
        ]);
        let result = transfer_managed_context_package_with_resume(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan: fixture.plan,
                target_environment_id: "environment-1".into(),
                target_kernel_id: "target-kernel".into(),
                target_key_thumbprint: "a".repeat(64),
                package: fixture.package,
                capability: RelayManagedContextCapability::new("capability".into()),
            },
            Some(ManagedContextOutboundResume {
                transfer_id: "transfer-1".into(),
                max_chunk_bytes: 512,
            }),
            |_| panic!("MP-08 checkpoint retry must not rearm"),
            |_| {},
        )
        .await;
        std::fs::remove_dir_all(fixture_root).unwrap();
        result.expect("MP-08 restart before Begin must resume the existing transfer");
        assert!(matches!(
            transport.requests().as_slice(),
            [
                RelayPeerRequest::GetManagedContextImportStatus { .. },
                RelayPeerRequest::BeginManagedContextImport { .. },
                RelayPeerRequest::UploadManagedContextChunk { .. },
                RelayPeerRequest::FinalizeManagedContextImport { .. },
            ]
        ));
    }

    #[tokio::test]
    async fn streams_package_in_bounded_chunks_and_returns_receipt() {
        let fixture = outbound_fixture(700_000);
        let fixture_root = fixture.root.clone();
        let capability = RelayManagedContextCapability::new("capability".to_string());
        let receipt = receipt(&fixture.package.package_sha256, &fixture.plan.plan_digest);
        let transport = FakeTransport::new(vec![
            Ok(armed(&capability, 300_000)),
            Ok(status(
                RelayManagedContextTransferPhase::Armed,
                0,
                None,
                700_000,
            )),
            Ok(status(
                RelayManagedContextTransferPhase::Receiving,
                300_000,
                None,
                700_000,
            )),
            Ok(status(
                RelayManagedContextTransferPhase::Receiving,
                600_000,
                None,
                700_000,
            )),
            Ok(status(
                RelayManagedContextTransferPhase::ReadyToImport,
                700_000,
                None,
                700_000,
            )),
            Ok(status(
                RelayManagedContextTransferPhase::Consumed,
                700_000,
                Some(receipt.clone()),
                700_000,
            )),
        ]);
        let result = transfer_managed_context_package(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan: fixture.plan,
                target_environment_id: "environment-1".to_string(),
                target_kernel_id: "target-kernel".to_string(),
                target_key_thumbprint: "a".repeat(64),
                package: fixture.package,
                capability,
            },
            |_| {},
        )
        .await
        .expect("transfer should complete");
        assert_eq!(result.receipt, receipt);
        let requests = transport.requests();
        let uploads = requests
            .iter()
            .filter_map(|request| match request {
                RelayPeerRequest::UploadManagedContextChunk {
                    offset,
                    data_base64,
                    ..
                } => Some((*offset, data_base64.clone().into_inner())),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(uploads.len(), 3);
        assert_eq!(uploads[0].0, 0);
        assert_eq!(uploads[1].0, 300_000);
        assert_eq!(uploads[2].0, 600_000);
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&uploads[2].1)
                .expect("chunk base64")
                .len(),
            100_000
        );
        std::fs::remove_dir_all(fixture_root).expect("fixture cleanup");
    }

    #[tokio::test]
    async fn rejects_peer_without_directory_receipt_protocol_before_upload() {
        let mut fixture = outbound_fixture(10);
        let fixture_root = fixture.root.clone();
        fixture.plan.development = ManagedContextDevelopmentSelection::SourceProjects {
            projects: vec![
                crate::managed_context::package::ManagedContextSourceProject {
                    project_id: "plain-project".to_string(),
                    repositories: vec![
                crate::managed_context::development::DevelopmentSourceRepositoryBinding {
                    role: crate::managed_context::development::DevelopmentRepositoryRole::Primary,
                    workspace_id: "plain-workspace".to_string(),
                    worktree_id: None,
                },
            ],
                },
            ],
        };
        fixture.package.plan = fixture.plan.clone();
        let capability = RelayManagedContextCapability::new("capability".to_string());
        let transport = FakeTransport::new(vec![Ok(armed_with_version(
            &capability,
            512,
            MINIMUM_RELAY_PEER_RUNTIME_VERSION - 1,
        ))]);

        let error = transfer_managed_context_package(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan: fixture.plan,
                target_environment_id: "environment-1".to_string(),
                target_kernel_id: "target-kernel".to_string(),
                target_key_thumbprint: "a".repeat(64),
                package: fixture.package,
                capability,
            },
            |_| {},
        )
        .await
        .expect_err("a peer without directory receipt support must fail before upload");

        assert!(error
            .to_string()
            .contains("does not support the selected managed-context protocol"));
        assert_eq!(transport.requests().len(), 1, "only arm may be sent");
        std::fs::remove_dir_all(fixture_root).expect("fixture cleanup");
    }

    #[tokio::test]
    async fn resumes_from_target_offset_and_recovers_lost_finalize_response() {
        let fixture = outbound_fixture(600_000);
        let fixture_root = fixture.root.clone();
        let capability = RelayManagedContextCapability::new("capability".to_string());
        let receipt = receipt(&fixture.package.package_sha256, &fixture.plan.plan_digest);
        let transport = FakeTransport::new(vec![
            Ok(armed(&capability, 400_000)),
            Ok(status(
                RelayManagedContextTransferPhase::Receiving,
                400_000,
                None,
                600_000,
            )),
            Ok(status(
                RelayManagedContextTransferPhase::ReadyToImport,
                600_000,
                None,
                600_000,
            )),
            Err(DaemonError::LocalTransport {
                operation: "test",
                message: "lost response".to_string(),
            }),
            Ok(status(
                RelayManagedContextTransferPhase::Importing,
                600_000,
                None,
                600_000,
            )),
            Ok(status(
                RelayManagedContextTransferPhase::Consumed,
                600_000,
                Some(receipt.clone()),
                600_000,
            )),
        ]);
        let result = transfer_managed_context_package(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan: fixture.plan,
                target_environment_id: "environment-1".to_string(),
                target_kernel_id: "target-kernel".to_string(),
                target_key_thumbprint: "a".repeat(64),
                package: fixture.package,
                capability,
            },
            |_| {},
        )
        .await
        .expect("transfer should recover");
        assert_eq!(result.receipt, receipt);
        let requests = transport.requests();
        let upload = requests
            .iter()
            .find_map(|request| match request {
                RelayPeerRequest::UploadManagedContextChunk { offset, .. } => Some(*offset),
                _ => None,
            })
            .expect("upload request");
        assert_eq!(upload, 400_000);
        assert!(requests.iter().any(|request| matches!(
            request,
            RelayPeerRequest::GetManagedContextImportStatus { .. }
        )));
        std::fs::remove_dir_all(fixture_root).expect("fixture cleanup");
    }

    #[tokio::test]
    async fn rejects_conflicting_receipt() {
        let fixture = outbound_fixture(10);
        let fixture_root = fixture.root.clone();
        let capability = RelayManagedContextCapability::new("capability".to_string());
        let transport = FakeTransport::new(vec![
            Ok(armed(&capability, 512)),
            Ok(status(RelayManagedContextTransferPhase::Armed, 0, None, 10)),
            Ok(status(
                RelayManagedContextTransferPhase::ReadyToImport,
                10,
                None,
                10,
            )),
            Ok(status(
                RelayManagedContextTransferPhase::Consumed,
                10,
                Some(receipt(&"0".repeat(64), &fixture.plan.plan_digest)),
                10,
            )),
        ]);
        let error = transfer_managed_context_package(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan: fixture.plan,
                target_environment_id: "environment-1".to_string(),
                target_kernel_id: "target-kernel".to_string(),
                target_key_thumbprint: "a".repeat(64),
                package: fixture.package,
                capability,
            },
            |_| {},
        )
        .await
        .expect_err("conflicting receipt should fail");
        assert!(error
            .to_string()
            .contains("conflicting managed-context receipt"));
        std::fs::remove_dir_all(fixture_root).expect("fixture cleanup");
    }

    #[tokio::test]
    async fn preserves_arm_rejection_code_and_retryability() {
        let fixture = outbound_fixture(10);
        let fixture_root = fixture.root.clone();
        let capability = RelayManagedContextCapability::new("capability".to_string());
        let transport =
            FakeTransport::new(vec![Ok(RelayPeerResponse::ManagedContextImportFailed {
                code: "authorization_failed".to_string(),
                retryable: true,
            })]);
        let error = transfer_managed_context_package(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan: fixture.plan,
                target_environment_id: "environment-1".to_string(),
                target_kernel_id: "target-kernel".to_string(),
                target_key_thumbprint: "a".repeat(64),
                package: fixture.package,
                capability,
            },
            |_| {},
        )
        .await
        .expect_err("target rejection should fail");
        assert!(matches!(
            error,
            DaemonError::ManagedContext {
                code: "target_import_failed",
                operation: "send managed context",
                message,
                retryable: true,
            } if message == "target kernel rejected managed context with `authorization_failed`"
        ));
        std::fs::remove_dir_all(fixture_root).expect("fixture cleanup");
    }

    #[tokio::test]
    async fn reports_a_closed_receiving_vault_as_its_own_reason_class() {
        let fixture = outbound_fixture(10);
        let fixture_root = fixture.root.clone();
        let transport =
            FakeTransport::new(vec![Ok(RelayPeerResponse::ManagedContextImportFailed {
                code: "target_vault_locked".to_string(),
                retryable: true,
            })]);
        let error = transfer_managed_context_package(
            &transport,
            ManagedContextOutboundTransferRequest {
                plan: fixture.plan,
                target_environment_id: "environment-1".to_string(),
                target_kernel_id: "target-kernel".to_string(),
                target_key_thumbprint: "a".repeat(64),
                package: fixture.package,
                capability: RelayManagedContextCapability::new("capability".to_string()),
            },
            |_| {},
        )
        .await
        .expect_err("a closed receiving Vault refuses the transfer");
        assert!(matches!(
            error,
            DaemonError::ManagedContext {
                code: "target_vault_locked",
                retryable: true,
                ..
            }
        ));
        std::fs::remove_dir_all(fixture_root).expect("fixture cleanup");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_hard_linked_package_before_contacting_the_target() {
        let fixture = outbound_fixture(10);
        std::fs::hard_link(
            &fixture.package.package_path,
            fixture.root.join("package-hard-link"),
        )
        .expect("hard link package");
        let error = open_verified_package(&fixture.package).expect_err("hard link must fail");
        assert!(error.to_string().contains("must not be hard-linked"));
        std::fs::remove_dir_all(fixture.root).expect("fixture cleanup");
    }

    struct OutboundFixture {
        root: PathBuf,
        plan: ManagedContextPlanBinding,
        package: ManagedContextPackageExportResult,
    }

    #[cfg(unix)]
    #[test]
    fn mp11_outbound_package_fifo_is_rejected_without_waiting() {
        crate::test_support::assert_fifo_rejected(|path| {
            let mut fixture = outbound_fixture(1);
            fixture.package.package_path = path;
            let result = open_verified_package(&fixture.package).is_err();
            std::fs::remove_dir_all(fixture.root).unwrap();
            result
        });
    }
    fn outbound_fixture(size: usize) -> OutboundFixture {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-context-outbound-test-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).expect("fixture root");
        let package_path = root.join("context.pkg");
        let bytes = vec![7_u8; size];
        std::fs::write(&package_path, &bytes).expect("fixture package");
        let plan = ManagedContextPlanBinding {
            destination: None,
            context_id: "context-1".to_string(),
            plan_digest: format!("sha256:{}", "1".repeat(64)),
            kernel_context: ManagedContextKernelSelection::Empty,
            development: ManagedContextDevelopmentSelection::Empty,
            provider_accounts: ManagedContextProviderAccountSelection::None,
            git_credentials: ManagedContextGitCredentialSelection::None,
            event_connections: Default::default(),
        };
        OutboundFixture {
            root,
            plan: plan.clone(),
            package: ManagedContextPackageExportResult {
                plan,
                package_path,
                package_sha256: sha256_hex(&bytes),
                package_size_bytes: size as u64,
                development_archive_sha256s: Vec::new(),
                kernel_context_snapshot_sha256: None,
                provider_accounts_sha256: None,
                git_credentials_sha256: None,
            },
        }
    }

    fn armed(
        capability: &RelayManagedContextCapability,
        max_chunk_bytes: usize,
    ) -> RelayPeerResponse {
        armed_with_version(capability, max_chunk_bytes, RELAY_PEER_PROTOCOL_VERSION)
    }

    fn armed_with_version(
        capability: &RelayManagedContextCapability,
        max_chunk_bytes: usize,
        relay_peer_protocol_version: u32,
    ) -> RelayPeerResponse {
        RelayPeerResponse::ManagedContextImportArmed {
            transfer_id: "transfer-1".to_string(),
            capability: capability.clone(),
            expires_at_ms: u64::MAX,
            max_chunk_bytes,
            relay_peer_protocol_version,
        }
    }

    fn status(
        phase: RelayManagedContextTransferPhase,
        accepted_bytes: u64,
        receipt: Option<RelayManagedContextImportReceipt>,
        archive_size_bytes: u64,
    ) -> RelayPeerResponse {
        RelayPeerResponse::ManagedContextImportStatus {
            status: RelayManagedContextTransferStatus {
                transfer_id: "transfer-1".to_string(),
                phase,
                accepted_bytes,
                archive_size_bytes,
                expires_at_ms: u64::MAX,
                receipt,
            },
        }
    }

    fn receipt(package_sha256: &str, plan_digest: &str) -> RelayManagedContextImportReceipt {
        RelayManagedContextImportReceipt {
            destination: None,
            transfer_id: "transfer-1".to_string(),
            archive_sha256: package_sha256.to_string(),
            plan_digest: plan_digest.to_string(),
            development: RelayManagedDevelopmentContextImportReceipt::Empty,
            kernel_context: RelayManagedKernelContextImportReceipt::Empty,
            receipt_sha256: "b".repeat(64),
        }
    }

    #[allow(dead_code)]
    fn _package_kinds_compile() -> (
        ManagedContextPackageDevelopment,
        ManagedContextPackageKernel,
    ) {
        (
            ManagedContextPackageDevelopment::Empty,
            ManagedContextPackageKernel::Empty,
        )
    }
}
