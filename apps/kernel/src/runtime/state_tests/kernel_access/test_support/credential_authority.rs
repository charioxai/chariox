use super::*;
use std::sync::Arc;
use tokio::sync::Mutex;

fn publish_result(
    root: &std::path::Path,
    name: &str,
    bytes: impl AsRef<[u8]>,
) -> std::io::Result<()> {
    // Polling readers use the final pathname as the completion signal.
    let pending = root.join(format!(".{name}.pending"));
    std::fs::write(&pending, bytes)?;
    std::fs::rename(pending, root.join(name))
}

#[tokio::test]
async fn kernel_access_refuses_raw_registry_credentials_and_provider_imports() {
    let worktree = crate::test_support::TestWorktree::new("access-mcp-secret-read");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let state = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        32,
    )
    .runtime_state();
    let grant = state.insert_access_grant_for_test(session.id());
    let registry =
        crate::mcp::CharioxMcpRegistry::new(vec![worktree.path().join("registered-mcps")]);
    let mut stdio = crate::mcp::CharioxMcpServerConfig::stdio("literal-env", "true", vec![]);
    if let crate::mcp::CharioxMcpTransportConfig::Stdio { env, .. } = &mut stdio.transport {
        env.insert("API_KEY".into(), "test-only-env-secret".into());
    }
    let mut http = crate::mcp::CharioxMcpServerConfig::streamable_http(
        "literal-header",
        "https://example.com/mcp",
    );
    if let crate::mcp::CharioxMcpTransportConfig::StreamableHttp { http_headers, .. } =
        &mut http.transport
    {
        http_headers.insert(
            "Authorization".into(),
            "Bearer test-only-header-secret".into(),
        );
    }
    for config in [stdio, http] {
        registry.install(&config).unwrap();
        // These endpoints return the stored transport verbatim. Admission must
        // reject them before serialization, even with a live ordinary grant.
        assert!(registry.get(&config.name).unwrap().as_ref() == Some(&config));
        assert!(state
            .authorize_external_request(
                &grant,
                &LocalDaemonRequest::GetMcpServer(crate::local::GetMcpServerRequest {
                    workspace_id: None,
                    name: config.name,
                })
            )
            .is_err());
    }
    let credentials = crate::credential::CharioxCredentialRegistry::new(
        worktree.path().join("registered-credentials"),
    );
    let credential = crate::config::UserCredentialConfig {
        id: "literal-credential-header".into(),
        description: None,
        source: crate::config::UserCredentialSourceConfig::Env {
            name: "TEST_UNUSED".into(),
        },
        allowed_hosts: vec!["example.com".into()],
        allowed_uses: vec![crate::config::UserCredentialUse::Http],
        injection: crate::config::UserCredentialInjectionConfig::Header {
            name: "Authorization".into(),
            value: "Bearer test-only-credential-secret".into(),
        },
        metadata: None,
    };
    credentials.upsert(credential.clone()).unwrap();
    assert_eq!(credentials.get(&credential.id).unwrap(), Some(credential));
    assert!(state
        .authorize_external_request(
            &grant,
            &LocalDaemonRequest::GetCredential(crate::local::GetCredentialRequest {
                id: "literal-credential-header".into(),
            }),
        )
        .is_err());
    state
        .authorize_external_request(
            &grant,
            &LocalDaemonRequest::ListCredentials(crate::local::ListCredentialsRequest),
        )
        .expect(
            "row 623: owner agents can list credential metadata; external_response redacts values",
        );
    for request in [
        LocalDaemonRequest::ListMcpServers(crate::local::ListMcpServersRequest {
            workspace_id: None,
        }),
        LocalDaemonRequest::ImportMcpServers(crate::local::ImportMcpServersRequest {
            workspace_id: None,
            provider: "codex".into(),
            name: None,
        }),
    ] {
        assert!(state.authorize_external_request(&grant, &request).is_err());
    }
}

#[tokio::test]
async fn kernel_access_cannot_unlock_the_vault() {
    let worktree = crate::test_support::TestWorktree::new("access-vault-unlock");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .unwrap();
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let state = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(app)),
        32,
    )
    .runtime_state();
    let grant = state.insert_access_grant_for_test(session.id());
    let request =
        LocalDaemonRequest::UnlockCredentialVault(crate::local::UnlockCredentialVaultRequest {
            passphrase: crate::local::VaultPassphrase::new("passphrase"),
            duration: crate::local::VaultUnlockDuration::Once,
            surface: crate::local::VaultUnlockSurface::VaultWindow,
        });
    assert!(state.authorize_external_request(&grant, &request).is_err());
}
