use crate::local::{
    CopyVaultEntryToKernelRequest, LocalDaemonRequest, LocalDaemonResponse,
    LOCAL_DAEMON_PROTOCOL_VERSION,
};
use crate::transport::relay_peer::{
    RelayPeerRequest, RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION,
};
use crate::vault_entry_copy::{VaultEntryCopyBinding, VaultEntryCopyReceipt, VaultEntryCopySecret};

#[test]
fn local_and_peer_vault_entry_copy_protocol_shapes_are_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    const _: () = assert!(RELAY_PEER_PROTOCOL_VERSION >= 462);

    let thumb = "a".repeat(64);
    let request = LocalDaemonRequest::CopyVaultEntryToKernel(CopyVaultEntryToKernelRequest {
        credential_id: "oauth-client-google".into(),
        target_credential_id: Some("oauth-client-google".into()),
        target_kernel_id: "kernel-target".into(),
        target_key_thumbprint: thumb.clone(),
        replace: false,
    });
    let request_json = serde_json::to_value(&request).unwrap();
    let roundtrip: LocalDaemonRequest = serde_json::from_value(request_json).unwrap();
    assert_eq!(roundtrip, request);

    let receipt = VaultEntryCopyReceipt {
        source_kernel_id: "kernel-source".into(),
        target_kernel_id: "kernel-target".into(),
        source_credential_id: "oauth-client-google".into(),
        target_credential_id: "oauth-client-google".into(),
        replaced: false,
    };
    let response = LocalDaemonResponse::VaultEntryCopied {
        receipt: receipt.clone(),
    };
    let response_json = serde_json::to_value(&response).unwrap();
    let roundtrip_resp: LocalDaemonResponse = serde_json::from_value(response_json).unwrap();
    assert_eq!(roundtrip_resp, response);

    let peer_req = RelayPeerRequest::InstallVaultEntryCopy {
        binding: VaultEntryCopyBinding {
            source_kernel_id: "kernel-source".into(),
            source_key_thumbprint: thumb.clone(),
            target_kernel_id: "kernel-target".into(),
            target_key_thumbprint: thumb,
            source_credential_id: "oauth-client-google".into(),
            target_credential_id: "oauth-client-google".into(),
            replace: false,
        },
        credential: crate::config::UserCredentialConfig {
            id: "oauth-client-google".into(),
            description: None,
            source: crate::config::UserCredentialSourceConfig::Vault {
                key: "oauth-client-google".into(),
            },
            allowed_hosts: vec![],
            allowed_uses: vec![crate::config::UserCredentialUse::Env],
            injection: crate::config::UserCredentialInjectionConfig::Env,
            metadata: None,
        },
        secret: VaultEntryCopySecret::new("secret-value".into()).unwrap(),
    };
    let peer_req_json = serde_json::to_value(&peer_req).unwrap();
    let _: RelayPeerRequest = serde_json::from_value(peer_req_json).unwrap();

    let peer_resp = RelayPeerResponse::VaultEntryCopyInstalled { receipt };
    let peer_resp_json = serde_json::to_value(&peer_resp).unwrap();
    let roundtrip_peer: RelayPeerResponse = serde_json::from_value(peer_resp_json).unwrap();
    assert_eq!(roundtrip_peer, peer_resp);
}
