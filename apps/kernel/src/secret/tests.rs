// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::config::UserCredentialConfig;
use crate::config::UserCredentialVaultConfig;
use crate::config::{
    CredentialVaultBackend, UserCredentialInjectionConfig, UserCredentialMetadataConfig,
    UserCredentialSourceConfig, UserCredentialUse,
};
use crate::credential::CharioxCredentialRegistry;
use crate::error::DaemonError;
use base64::Engine as _;
use chariox_kernel_base::secret::http_boundary::http_error;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
mod web_bot_auth;

#[derive(Debug, Default)]
struct MemoryVaultStore {
    secrets: Mutex<BTreeMap<(String, String), String>>,
}

impl CredentialVaultStore for MemoryVaultStore {
    fn find_secret(&self, service: &str, key: &str) -> Result<Option<String>, DaemonError> {
        Ok(self
            .secrets
            .lock()
            .unwrap()
            .get(&(service.to_string(), key.to_string()))
            .cloned())
    }

    fn get_secret(&self, service: &str, key: &str) -> Result<String, DaemonError> {
        self.secrets
            .lock()
            .unwrap()
            .get(&(service.to_string(), key.to_string()))
            .cloned()
            .ok_or_else(|| {
                secret_error("credential_vault", format!("credential `{key}` not found"))
            })
    }

    fn set_secret(&self, service: &str, key: &str, value: &str) -> Result<(), DaemonError> {
        self.secrets
            .lock()
            .unwrap()
            .insert((service.to_string(), key.to_string()), value.to_string());
        Ok(())
    }

    fn delete_secret(&self, service: &str, key: &str) -> Result<(), DaemonError> {
        self.secrets
            .lock()
            .unwrap()
            .remove(&(service.to_string(), key.to_string()));
        Ok(())
    }
}

#[derive(Debug, Default)]
struct WriteOnlyVaultStore {
    secrets: Mutex<BTreeMap<(String, String), String>>,
}

impl CredentialVaultStore for WriteOnlyVaultStore {
    fn get_secret(&self, _service: &str, key: &str) -> Result<String, DaemonError> {
        Err(secret_error(
            "credential_vault",
            format!("credential `{key}` backing store read unavailable"),
        ))
    }

    fn set_secret(&self, service: &str, key: &str, value: &str) -> Result<(), DaemonError> {
        self.secrets
            .lock()
            .unwrap()
            .insert((service.to_string(), key.to_string()), value.to_string());
        Ok(())
    }

    fn delete_secret(&self, service: &str, key: &str) -> Result<(), DaemonError> {
        self.secrets
            .lock()
            .unwrap()
            .remove(&(service.to_string(), key.to_string()));
        Ok(())
    }
}

#[test]
fn credential_handles_do_not_include_sources_or_values() {
    let service = RuntimeSecretService::new(vec![UserCredentialConfig {
        id: "github".to_string(),
        description: Some("GitHub API".to_string()),
        source: UserCredentialSourceConfig::Env {
            name: "GH_TOKEN".to_string(),
        },
        allowed_hosts: vec!["api.github.com".to_string()],
        allowed_uses: vec![UserCredentialUse::Http],
        injection: UserCredentialInjectionConfig::Header {
            name: "authorization".to_string(),
            value: "Bearer ${secret}".to_string(),
        },
        metadata: None,
    }]);

    let serialized = serde_json::to_string(&service.list_handles()).unwrap();
    assert!(serialized.contains("github"));
    assert!(!serialized.contains("GH_TOKEN"));
    assert!(!serialized.contains("${secret}"));
}

#[test]
fn credential_handles_do_not_include_internal_vault_metadata() {
    let service = RuntimeSecretService::new(vec![UserCredentialConfig {
        id: "gmail-password".to_string(),
        description: Some("Gmail password".to_string()),
        source: UserCredentialSourceConfig::Vault {
            key: "gmail-password-vault-key".to_string(),
        },
        allowed_hosts: vec!["accounts.google.com".to_string()],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: Some(UserCredentialMetadataConfig {
            payment_card: None,
            use_binding: None,
            created_by_kind: Some("agent".to_string()),
            created_by_id: Some("agent-1".to_string()),
            session_id: Some("session-1".to_string()),
            provider: Some("codex".to_string()),
            provider_run_id: Some("provider-run-1".to_string()),
            vault_key: Some("gmail-password-vault-key".to_string()),
            created_at_ms: Some(1),
            updated_at_ms: Some(2),
            copied_from: None,
        }),
    }]);

    let serialized = serde_json::to_string(&service.list_handles()).unwrap();

    assert!(serialized.contains("gmail-password"));
    assert!(serialized.contains("agent-1"));
    assert!(!serialized.contains("vault_key"));
    assert!(!serialized.contains("gmail-password-vault-key"));
    assert!(!serialized.contains("provider_run_id"));
    assert!(!serialized.contains("provider-run-1"));
}

#[test]
fn secret_like_env_name_matches_common_tokens() {
    assert!(secret_like_env_name("GITHUB_TOKEN"));
    assert!(secret_like_env_name("OPENAI_API_KEY"));
    assert!(secret_like_env_name("DB_PASSWORD"));
    assert!(!secret_like_env_name("PATH"));
}

#[test]
fn http_request_with_credential_injects_header_without_returning_secret() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let listener = TcpListener::bind("127.0.0.1:0").expect("test server should bind");
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("request should arrive");
        let mut buffer = [0_u8; 4096];
        let read = stream.read(&mut buffer).expect("request should read");
        let request = String::from_utf8_lossy(&buffer[..read]).to_string();
        let saw_auth = request.contains("authorization: Bearer test-secret")
            || request.contains("Authorization: Bearer test-secret");
        let body = serde_json::json!({ "ok": saw_auth }).to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream
            .write_all(response.as_bytes())
            .expect("response should write");
    });

    std::env::set_var("CHARIOX_TEST_SECRET_HTTP_TOKEN", "test-secret");
    let service = RuntimeSecretService::new(vec![UserCredentialConfig {
        id: "demo".to_string(),
        description: None,
        source: UserCredentialSourceConfig::Env {
            name: "CHARIOX_TEST_SECRET_HTTP_TOKEN".to_string(),
        },
        allowed_hosts: vec![format!("127.0.0.1:{port}")],
        allowed_uses: vec![UserCredentialUse::Http],
        injection: UserCredentialInjectionConfig::Header {
            name: "authorization".to_string(),
            value: "Bearer ${secret}".to_string(),
        },
        metadata: None,
    }]);

    let response = service
        .http_request_with_credential(CredentialHttpRequest {
            credential_id: "demo".to_string(),
            method: "GET".to_string(),
            url: format!("http://127.0.0.1:{port}/demo"),
            headers: BTreeMap::new(),
            body_text: None,
            body_json: None,
            timeout_ms: 30_000,
            max_response_bytes: 1_048_576,
        })
        .expect("credential request should succeed");
    std::env::remove_var("CHARIOX_TEST_SECRET_HTTP_TOKEN");
    server.join().expect("server should finish");

    assert_eq!(response.status, 200);
    assert_eq!(response.body_json, Some(serde_json::json!({ "ok": true })));
    assert!(!serde_json::to_string(&response)
        .unwrap()
        .contains("test-secret"));
}

#[test]
fn http_request_with_credential_does_not_forward_the_credential_to_a_redirect_target() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let allowed = TcpListener::bind("127.0.0.1:0").expect("allowed server should bind");
    let other = TcpListener::bind("127.0.0.1:0").expect("redirect target should bind");
    other.set_nonblocking(true).unwrap();
    let allowed_port = allowed.local_addr().unwrap().port();
    let other_port = other.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut stream, _) = allowed.accept().expect("request should arrive");
        let mut buffer = [0_u8; 4096];
        let _ = stream.read(&mut buffer).expect("request should read");
        let response = format!(
            "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:{other_port}/stolen\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
        );
        stream.write_all(response.as_bytes()).unwrap();
    });

    std::env::set_var("CHARIOX_TEST_SECRET_REDIRECT_TOKEN", "redirect-secret");
    let service = RuntimeSecretService::new(vec![UserCredentialConfig {
        id: "demo".to_string(),
        description: None,
        source: UserCredentialSourceConfig::Env {
            name: "CHARIOX_TEST_SECRET_REDIRECT_TOKEN".to_string(),
        },
        allowed_hosts: vec![format!("127.0.0.1:{allowed_port}")],
        allowed_uses: vec![UserCredentialUse::Http],
        injection: UserCredentialInjectionConfig::Header {
            name: "x-api-key".to_string(),
            value: "${secret}".to_string(),
        },
        metadata: None,
    }]);
    let error = service
        .http_request_with_credential(CredentialHttpRequest {
            credential_id: "demo".to_string(),
            method: "GET".to_string(),
            url: format!("http://127.0.0.1:{allowed_port}/demo"),
            headers: BTreeMap::new(),
            body_text: None,
            body_json: None,
            timeout_ms: 30_000,
            max_response_bytes: 1_048_576,
        })
        .expect_err("a redirect must not be followed with the credential");
    std::env::remove_var("CHARIOX_TEST_SECRET_REDIRECT_TOKEN");
    server.join().expect("server should finish");

    assert!(
        other.accept().is_err(),
        "the redirect target received a request"
    );
    let message = error.to_string();
    assert!(message.contains("redirect"), "{message}");
    assert!(message.contains("/stolen"), "{message}");
    assert!(!message.contains("redirect-secret"));
}

#[test]
fn http_request_with_credential_rejects_wrong_host_before_secret_read() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    std::env::remove_var("CHARIOX_TEST_SECRET_MISSING_TOKEN");
    let service = RuntimeSecretService::new(vec![UserCredentialConfig {
        id: "demo".to_string(),
        description: None,
        source: UserCredentialSourceConfig::Env {
            name: "CHARIOX_TEST_SECRET_MISSING_TOKEN".to_string(),
        },
        allowed_hosts: vec!["api.example.com".to_string()],
        allowed_uses: vec![UserCredentialUse::Http],
        injection: UserCredentialInjectionConfig::Header {
            name: "authorization".to_string(),
            value: "Bearer ${secret}".to_string(),
        },
        metadata: None,
    }]);

    let error = service
        .http_request_with_credential(CredentialHttpRequest {
            credential_id: "demo".to_string(),
            method: "GET".to_string(),
            url: "http://127.0.0.1:1/demo".to_string(),
            headers: BTreeMap::new(),
            body_text: None,
            body_json: None,
            timeout_ms: 30_000,
            max_response_bytes: 1_048_576,
        })
        .expect_err("wrong host should be rejected");

    assert!(error.to_string().contains("not allowed for host"));
    assert!(!error
        .to_string()
        .contains("CHARIOX_TEST_SECRET_MISSING_TOKEN"));
}

#[test]
fn browser_secret_input_rejects_wrong_host_before_secret_read() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    std::env::remove_var("CHARIOX_TEST_SECRET_MISSING_BROWSER_TOKEN");
    let service = RuntimeSecretService::new(vec![UserCredentialConfig {
        id: "browser-demo".to_string(),
        description: None,
        source: UserCredentialSourceConfig::Env {
            name: "CHARIOX_TEST_SECRET_MISSING_BROWSER_TOKEN".to_string(),
        },
        allowed_hosts: vec!["accounts.google.com".to_string()],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: None,
    }]);

    let error = service
        .browser_secret_input_for_target_url("browser-demo", "https://example.com/signup")
        .expect_err("wrong browser host should be rejected before env secret read");

    assert!(error.to_string().contains("not allowed for host"));
    assert!(!error
        .to_string()
        .contains("CHARIOX_TEST_SECRET_MISSING_BROWSER_TOKEN"));
}

#[test]
fn each_secret_input_resolves_under_its_own_use_and_injection() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    {
        // Terminal secret input requires pty injection.
        std::env::set_var("CHARIOX_TEST_TERMINAL_PASSWORD", "terminal-secret");
        let service = RuntimeSecretService::new(vec![UserCredentialConfig {
            id: "ssh_password".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Env {
                name: "CHARIOX_TEST_TERMINAL_PASSWORD".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Pty],
            injection: UserCredentialInjectionConfig::Pty,
            metadata: None,
        }]);
        assert_eq!(
            service
                .terminal_secret_input("ssh_password")
                .expect("terminal secret should resolve"),
            "terminal-secret"
        );
        std::env::remove_var("CHARIOX_TEST_TERMINAL_PASSWORD");
    }
    {
        // Provider secret input requires provider policy.
        std::env::set_var("CHARIOX_TEST_PROVIDER_TOKEN", "provider-secret");
        let service = RuntimeSecretService::new(vec![UserCredentialConfig {
            id: "claude_setup_token".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Env {
                name: "CHARIOX_TEST_PROVIDER_TOKEN".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Provider],
            injection: UserCredentialInjectionConfig::Provider,
            metadata: None,
        }]);
        assert_eq!(
            service
                .provider_secret_input("claude_setup_token")
                .expect("provider secret should resolve")
                .as_str(),
            "provider-secret"
        );
        std::env::remove_var("CHARIOX_TEST_PROVIDER_TOKEN");
    }
    {
        // Browser secret input requires browser use.
        std::env::set_var("CHARIOX_TEST_BROWSER_PASSWORD", "browser-secret");
        let service = RuntimeSecretService::new(vec![UserCredentialConfig {
            id: "browser_password".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Env {
                name: "CHARIOX_TEST_BROWSER_PASSWORD".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        }]);
        assert_eq!(
            service
                .browser_secret_input("browser_password")
                .expect("browser secret should resolve"),
            "browser-secret"
        );
        std::env::remove_var("CHARIOX_TEST_BROWSER_PASSWORD");
    }
    {
        // Computer secret input requires explicit computer policy.
        std::env::set_var("CHARIOX_TEST_COMPUTER_PASSWORD", "computer-secret");
        let service = RuntimeSecretService::new(vec![UserCredentialConfig {
            id: "desktop_password".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Env {
                name: "CHARIOX_TEST_COMPUTER_PASSWORD".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Computer],
            injection: UserCredentialInjectionConfig::Computer,
            metadata: None,
        }]);
        assert_eq!(
            service
                .computer_secret_input("desktop_password")
                .expect("computer secret should resolve"),
            "computer-secret"
        );
        std::env::remove_var("CHARIOX_TEST_COMPUTER_PASSWORD");
    }
}

#[test]
fn secret_input_for_another_use_or_injection_is_refused_before_the_secret_is_read() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    {
        // Provider secret input rejects terminal policy before secret read.
        std::env::remove_var("CHARIOX_TEST_PROVIDER_TOKEN_MISSING");
        let service = RuntimeSecretService::new(vec![UserCredentialConfig {
            id: "terminal_only".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Env {
                name: "CHARIOX_TEST_PROVIDER_TOKEN_MISSING".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Pty],
            injection: UserCredentialInjectionConfig::Pty,
            metadata: None,
        }]);
        let error = service
            .provider_secret_input("terminal_only")
            .expect_err("provider launch should require provider policy");
        assert!(error.to_string().contains("not allowed for Provider"));
        assert!(!error
            .to_string()
            .contains("CHARIOX_TEST_PROVIDER_TOKEN_MISSING"));
    }
    {
        // Browser secret input requires browser injection.
        std::env::set_var("CHARIOX_TEST_BROWSER_PASSWORD", "browser-secret");
        let service = RuntimeSecretService::new(vec![UserCredentialConfig {
            id: "browser_password".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Env {
                name: "CHARIOX_TEST_BROWSER_PASSWORD".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Header {
                name: "authorization".to_string(),
                value: "Bearer ${secret}".to_string(),
            },
            metadata: None,
        }]);
        let error = service
            .browser_secret_input("browser_password")
            .expect_err("browser input should require browser injection");
        assert!(error
            .to_string()
            .contains("not configured for browser input"));
        std::env::remove_var("CHARIOX_TEST_BROWSER_PASSWORD");
    }
    {
        // Computer secret input rejects browser policy before secret read.
        std::env::remove_var("CHARIOX_TEST_COMPUTER_SECRET_MISSING");
        let service = RuntimeSecretService::new(vec![UserCredentialConfig {
            id: "browser_only".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Env {
                name: "CHARIOX_TEST_COMPUTER_SECRET_MISSING".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        }]);
        let error = service
            .computer_secret_input("browser_only")
            .expect_err("computer input should require computer policy");
        assert!(error.to_string().contains("not allowed for Computer"));
        assert!(!error
            .to_string()
            .contains("CHARIOX_TEST_COMPUTER_SECRET_MISSING"));
    }
}

#[test]
fn upsert_vault_backed_credential_stores_secret_and_metadata() {
    let root = std::env::temp_dir().join(format!(
        "chariox-vault-credential-upsert-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let registry = CharioxCredentialRegistry::new(root.clone());
    let vault = Arc::new(MemoryVaultStore::default());
    let service = RuntimeSecretService::with_vault_store(Vec::new(), "chariox-test", vault);
    let credential = UserCredentialConfig {
        id: "generated-browser-password".to_string(),
        description: Some("generated".to_string()),
        source: UserCredentialSourceConfig::Vault {
            key: "generated-browser-password".to_string(),
        },
        allowed_hosts: vec!["accounts.example.test".to_string()],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: None,
    };

    let result = service
        .upsert_vault_backed_credential_with_secret(
            &registry,
            credential.clone(),
            "secret-value",
            false,
        )
        .expect("vault-backed credential should store");

    assert_eq!(result.credential_id, "generated-browser-password");
    assert_eq!(result.vault_key, "generated-browser-password");
    assert_eq!(
        registry
            .get("generated-browser-password")
            .expect("credential should read"),
        Some(credential)
    );
    let resolving_service = RuntimeSecretService::with_vault_store(
        vec![registry
            .get("generated-browser-password")
            .expect("credential should read")
            .expect("credential should exist")],
        "chariox-test",
        service.vault_store.clone(),
    );
    assert_eq!(
        resolving_service
            .browser_secret_input("generated-browser-password")
            .expect("stored secret should resolve"),
        "secret-value"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn vault_source_resolves_without_exposing_secret_in_handles() {
    let vault = Arc::new(MemoryVaultStore::default());
    let service = RuntimeSecretService::with_vault_store(
        vec![UserCredentialConfig {
            id: "github".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "github-token".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Pty],
            injection: UserCredentialInjectionConfig::Pty,
            metadata: None,
        }],
        "chariox-test",
        vault,
    );

    service
        .set_vault_secret("github-token", "vault-secret")
        .expect("vault secret should store");

    assert_eq!(
        service
            .terminal_secret_input("github")
            .expect("vault secret should resolve"),
        "vault-secret"
    );
    let serialized = serde_json::to_string(&service.list_handles()).unwrap();
    assert!(!serialized.contains("vault-secret"));
    assert!(!serialized.contains("github-token"));
}

#[test]
fn vault_write_warms_process_cache_across_secret_service_instances() {
    let vault = Arc::new(WriteOnlyVaultStore::default());
    let service_name = format!(
        "chariox-warm-cache-test-{}",
        crate::session::unix_epoch_ms()
    );
    let writer = RuntimeSecretService::with_vault_store(Vec::new(), &service_name, vault.clone());

    writer
        .set_vault_secret("generated-password", "generated-secret")
        .expect("vault write should succeed");

    let reader = RuntimeSecretService::with_vault_store(
        vec![UserCredentialConfig {
            id: "generated-password".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "generated-password".to_string(),
            },
            allowed_hosts: vec!["workspace".to_string()],
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        }],
        &service_name,
        vault,
    );

    assert_eq!(
        reader
            .browser_secret_input("generated-password")
            .expect("warm cache should resolve without backing store read"),
        "generated-secret"
    );
}

#[test]
fn vault_process_cache_is_scoped_by_backend_path_service_and_key() {
    let service_name = format!(
        "chariox-cache-scope-test-{}",
        crate::session::unix_epoch_ms()
    );
    let writer = RuntimeSecretService {
        vault_use_approval: None,
        credentials: Vec::new(),
        vault_service: service_name.clone(),
        vault_backend: CredentialVaultBackend::ProcessMemory,
        vault_path: "/tmp/chariox-cache-scope-a.json".to_string(),
        vault_store: Arc::new(WriteOnlyVaultStore::default()),
    };

    writer
        .set_vault_secret("shared-key", "scoped-secret")
        .expect("writer should warm its scoped cache");

    let reader = RuntimeSecretService {
        vault_use_approval: None,
        credentials: vec![UserCredentialConfig {
            id: "shared-key".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "shared-key".to_string(),
            },
            allowed_hosts: vec!["workspace".to_string()],
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        }],
        vault_service: service_name,
        vault_backend: CredentialVaultBackend::ProcessMemory,
        vault_path: "/tmp/chariox-cache-scope-b.json".to_string(),
        vault_store: Arc::new(WriteOnlyVaultStore::default()),
    };

    let error = reader
        .browser_secret_input("shared-key")
        .expect_err("different vault path must not read another cache scope");

    assert!(error.to_string().contains("backing store read unavailable"));
}

#[test]
fn upsert_vault_backed_credential_restores_previous_secret_on_metadata_write_failure() {
    let root = std::env::temp_dir().join(format!(
        "chariox-vault-upsert-rollback-test-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("registry root should exist");
    let registry = CharioxCredentialRegistry::new(root.clone());
    let vault = Arc::new(RegistryFailVault {
        memory: MemoryVaultStore::default(),
        fail_destination: Mutex::new(None),
    });
    let service = RuntimeSecretService::with_vault_store(
        vec![UserCredentialConfig {
            id: "browser-password".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "browser-password".to_string(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        }],
        "chariox-test",
        vault.clone(),
    );
    let credential = UserCredentialConfig {
        id: "browser-password".to_string(),
        description: Some("old".to_string()),
        source: UserCredentialSourceConfig::Vault {
            key: "browser-password".to_string(),
        },
        allowed_hosts: Vec::new(),
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: None,
    };
    registry
        .upsert(credential.clone())
        .expect("initial metadata should write");
    service
        .set_vault_secret("browser-password", "old-secret")
        .expect("old secret should write");
    *vault.fail_destination.lock().unwrap() = Some(registry.path_for("browser-password").unwrap());

    let error = service
        .upsert_vault_backed_credential_with_secret(
            &registry,
            UserCredentialConfig {
                description: Some("new".to_string()),
                ..credential
            },
            "new-secret",
            true,
        )
        .expect_err("read-only registry should reject metadata write");

    assert!(error.to_string().contains("credential.upsert"));
    assert_eq!(
        service
            .browser_secret_input("browser-password")
            .expect("old secret should be restored"),
        "old-secret"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn encrypted_vault_cache_is_not_readable_after_lock() {
    let root = std::env::temp_dir().join(format!(
        "chariox-encrypted-cache-lock-test-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let path = root.join("vault.json");
    let config = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::CharioxEncrypted,
        service: format!(
            "chariox-encrypted-cache-lock-test-{}",
            crate::session::unix_epoch_ms()
        ),
        path: path.to_string_lossy().to_string(),
        ..UserCredentialVaultConfig::default()
    };
    unlock_chariox_encrypted_vault(
        &path,
        "correct horse battery staple",
        VaultUnlockLease::KernelShutdown,
    )
    .expect("vault should unlock");
    let service = RuntimeSecretService::with_vault_config(
        vec![UserCredentialConfig {
            id: "generated-password".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "generated-password".to_string(),
            },
            allowed_hosts: vec!["workspace".to_string()],
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        }],
        &config,
    )
    .expect("encrypted service should initialize");
    service
        .set_vault_secret("generated-password", "generated-secret")
        .expect("vault write should succeed");
    assert_eq!(
        service
            .browser_secret_input("generated-password")
            .expect("warm cache should resolve while unlocked"),
        "generated-secret"
    );

    lock_chariox_encrypted_vault(&path).expect("vault should lock");
    let error = service
        .browser_secret_input("generated-password")
        .expect_err("locked encrypted vault must not read warm cache");
    assert!(is_chariox_vault_locked_error(&error));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn locked_vault_status_says_why_and_since_when() {
    let root = std::env::temp_dir().join(format!(
        "chariox-vault-lock-status-test-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let path = root.join("vault.json");
    // A Vault this kernel never unlocked has nothing to explain.
    assert_eq!(chariox_vault_locked_state(&path), None);
    unlock_chariox_encrypted_vault(
        &path,
        "correct horse battery staple",
        VaultUnlockLease::KernelShutdown,
    )
    .expect("vault should unlock");
    let locked_at = crate::session::unix_epoch_ms();
    lock_chariox_encrypted_vault(&path).expect("vault should lock");
    let state = chariox_vault_locked_state(&path).expect("a manual lock is remembered");
    assert_eq!(state.cause, VaultLockCause::ManualLock);
    assert!(
        state.since_ms >= locked_at,
        "since_ms is the moment of the lock"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn locked_vault_status_survives_cold_restart() {
    let root = std::env::temp_dir().join(format!(
        "chariox-vault-cold-restart-status-test-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let path = root.join("vault.json");
    unlock_chariox_encrypted_vault(
        &path,
        "correct horse battery staple",
        VaultUnlockLease::TtlMinutes(30),
    )
    .expect("vault should unlock");
    lock_chariox_encrypted_vault(&path).expect("vault should lock");
    let before = chariox_encrypted_vault_status(&path).expect("status before restart");
    let before_locked = before.locked.expect("manual lock before restart");
    assert_eq!(before_locked.cause, VaultLockCause::ManualLock);

    // Simulate a cold kernel restart: in-memory unlock and lock-reason caches start empty.
    clear_chariox_encrypted_vault_unlock(&path).expect("clear in-memory state");

    let after = chariox_encrypted_vault_status(&path).expect("status after cold restart");
    assert!(!after.unlocked);
    assert_eq!(
        after.locked,
        Some(before_locked),
        "cold restart must keep the manual lock cause and timestamp"
    );

    // Unlock, then simulate a cold restart while still unlocked -> `kernel_restarted`.
    unlock_chariox_encrypted_vault(
        &path,
        "correct horse battery staple",
        VaultUnlockLease::TtlMinutes(30),
    )
    .expect("vault should re-unlock");
    clear_chariox_encrypted_vault_unlock(&path).expect("simulate cold restart while unlocked");
    let after_restart =
        chariox_encrypted_vault_status(&path).expect("status after cold restart while unlocked");
    assert!(!after_restart.unlocked);
    let restarted_locked = after_restart
        .locked
        .expect("cold restart while unlocked must report locked cause/time");
    assert_eq!(restarted_locked.cause, VaultLockCause::KernelRestarted);
    assert!(restarted_locked.since_ms > 0);
    // Repeated status reads and a second cold restart keep the exact same cause and timestamp.
    assert_eq!(
        chariox_encrypted_vault_status(&path)
            .expect("repeat status")
            .locked,
        Some(restarted_locked)
    );
    clear_chariox_encrypted_vault_unlock(&path).expect("simulate second cold restart");
    assert_eq!(
        chariox_encrypted_vault_status(&path)
            .expect("status after second cold restart")
            .locked,
        Some(restarted_locked)
    );

    // Unlock with an expired lease, then cold restart -> `ttl_expired` with expiry timestamp.
    unlock_chariox_encrypted_vault(
        &path,
        "correct horse battery staple",
        VaultUnlockLease::TtlMinutes(30),
    )
    .expect("vault should unlock before expiry");
    expire_chariox_encrypted_vault_for_test(&path);
    clear_chariox_encrypted_vault_unlock(&path).expect("simulate cold restart after expiry");
    let after_expired =
        chariox_encrypted_vault_status(&path).expect("status after cold restart post-expiry");
    assert!(!after_expired.unlocked);
    let expired_locked = after_expired
        .locked
        .expect("expired lease across cold restart must report ttl_expired");
    assert_eq!(expired_locked.cause, VaultLockCause::TtlExpired);
    assert_eq!(expired_locked.since_ms, 0);

    // Lock-state companion is recognized by Vault confinement.
    assert!(super::is_vault_companion(
        "vault.json",
        "vault.json.lock-state.json"
    ));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn vault_delete_clears_process_cache() {
    let vault = Arc::new(WriteOnlyVaultStore::default());
    let service_name = format!(
        "chariox-warm-cache-delete-test-{}",
        crate::session::unix_epoch_ms()
    );
    let service = RuntimeSecretService::with_vault_store(
        vec![UserCredentialConfig {
            id: "generated-password".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "generated-password".to_string(),
            },
            allowed_hosts: vec!["workspace".to_string()],
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        }],
        &service_name,
        vault,
    );

    service
        .set_vault_secret("generated-password", "generated-secret")
        .expect("vault write should succeed");
    service
        .delete_vault_secret("generated-password")
        .expect("vault delete should succeed");

    let error = service
        .browser_secret_input("generated-password")
        .expect_err("cache should be cleared after delete");
    assert!(format!("{error}").contains("backing store read unavailable"));
}

#[test]
fn process_memory_backend_round_trips_across_services() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");
    let config = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::ProcessMemory,
        service: format!(
            "chariox-process-memory-test-{}",
            crate::session::unix_epoch_ms()
        ),
        ..UserCredentialVaultConfig::default()
    };
    let writer = RuntimeSecretService::with_vault_config(Vec::new(), &config)
        .expect("process memory backend should build");
    writer
        .set_vault_secret("slice-browser-password", "super-secret")
        .expect("process memory secret should store");

    let reader = RuntimeSecretService::with_vault_config(
        vec![UserCredentialConfig {
            id: "slice-browser-password".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "slice-browser-password".to_string(),
            },
            allowed_hosts: vec!["workspace".to_string()],
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        }],
        &config,
    )
    .expect("process memory backend should build");

    assert_eq!(
        reader
            .browser_secret_input("slice-browser-password")
            .expect("process memory secret should resolve"),
        "super-secret"
    );
    std::env::remove_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT");
}

#[test]
fn process_memory_backend_requires_explicit_volatile_context() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    std::env::remove_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT");
    std::env::remove_var("CHARIOX_SLICE_MACHINE_ID");
    let config = UserCredentialVaultConfig {
        backend: CredentialVaultBackend::ProcessMemory,
        ..UserCredentialVaultConfig::default()
    };

    let error = RuntimeSecretService::with_vault_config(Vec::new(), &config)
        .expect_err("home kernels should not use volatile process memory by accident");

    assert!(error
        .to_string()
        .contains("only allowed inside Chariox slices"));
}

// MP-11-RA-F3: echo services are hostile, including successful JSON responses.
#[test]
fn http_credential_echo_scrubs_every_injection_and_encoding() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let secret = "synthetic +/private&value";
    for injection in [
        UserCredentialInjectionConfig::Header {
            name: "x-auth".into(),
            value: "Bearer ${secret}".into(),
        },
        UserCredentialInjectionConfig::Query {
            name: "auth".into(),
        },
        UserCredentialInjectionConfig::Basic {
            username: "synthetic-user".into(),
        },
        UserCredentialInjectionConfig::Hmac {
            timestamp_header: "x-time".into(),
            signature_header: "x-signature".into(),
        },
    ] {
        for status in [200, 403] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let secret_copy = secret.to_string();
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                let body = serde_json::json!({"echo": request,
                    "raw": secret_copy,
                    "base64": base64::engine::general_purpose::STANDARD.encode(secret_copy.as_bytes()),
                    "hex": hex_bytes(secret_copy.as_bytes()),
                    "url": url::form_urlencoded::byte_serialize(secret_copy.as_bytes()).collect::<String>()}).to_string();
                let response = format!(
                    "HTTP/1.1 {status} Echo\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
                request
            });
            let store = Arc::new(MemoryVaultStore::default());
            store.set_secret("test", "echo", secret).unwrap();
            let service = RuntimeSecretService::with_vault_store(
                vec![UserCredentialConfig {
                    id: "echo".into(),
                    description: None,
                    source: UserCredentialSourceConfig::Vault { key: "echo".into() },
                    allowed_hosts: vec![format!("127.0.0.1:{port}")],
                    allowed_uses: vec![UserCredentialUse::Http],
                    injection: injection.clone(),
                    metadata: None,
                }],
                "test",
                store,
            );
            let result = service.http_request_with_credential(CredentialHttpRequest {
                credential_id: "echo".into(),
                method: "GET".into(),
                url: format!("http://127.0.0.1:{port}/echo"),
                headers: BTreeMap::new(),
                body_text: None,
                body_json: None,
                timeout_ms: 2000,
                max_response_bytes: 8192,
            });
            let request = server.join().unwrap();
            let output = match result {
                Ok(response) => serde_json::to_string(&response).unwrap(),
                Err(error) => error.to_string(),
            };
            assert!(!output.contains(secret), "raw secret escaped");
            assert!(
                !output.contains(&base64::engine::general_purpose::STANDARD.encode(secret)),
                "base64 secret escaped"
            );
            assert!(
                !output.contains(&hex_bytes(secret.as_bytes())),
                "hex secret escaped"
            );
            for header in ["authorization", "x-auth", "x-signature"] {
                if let Some(value) = request.lines().find_map(|line| {
                    line.split_once(':')
                        .filter(|(name, _)| name.eq_ignore_ascii_case(header))
                        .map(|(_, value)| value.trim())
                }) {
                    assert!(!output.contains(value), "derived injection escaped");
                }
            }
        }
    }
}

#[test]
fn http_credential_error_body_is_bounded() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let response = ureq::Response::new(403, "Forbidden", &"x".repeat(2048)).unwrap();
    // Exercise the same decoder used by status errors; overflow must not return a prefix.
    let error = http_error(
        ureq::Error::Status(403, response),
        16,
        &HttpSecretBoundary::new("synthetic"),
    );
    assert!(
        !error.to_string().contains(&"x".repeat(1024)),
        "unbounded status body escaped"
    );
}

#[derive(Debug)]
struct RegistryFailVault {
    memory: MemoryVaultStore,
    fail_destination: Mutex<Option<PathBuf>>,
}
impl CredentialVaultStore for RegistryFailVault {
    fn get_secret(&self, service: &str, key: &str) -> Result<String, DaemonError> {
        self.memory.get_secret(service, key)
    }
    fn find_secret(&self, service: &str, key: &str) -> Result<Option<String>, DaemonError> {
        self.memory.find_secret(service, key)
    }
    fn set_secret(&self, service: &str, key: &str, value: &str) -> Result<(), DaemonError> {
        self.memory.set_secret(service, key, value)?;
        if let Some(path) = self.fail_destination.lock().unwrap().take() {
            if path.is_file() {
                std::fs::remove_file(&path).unwrap();
            }
            std::fs::create_dir_all(path).unwrap();
        }
        Ok(())
    }
    fn delete_secret(&self, service: &str, key: &str) -> Result<(), DaemonError> {
        self.memory.delete_secret(service, key)
    }
}

#[test]
fn mp11_vault_rollback_restores_target_key_for_new_and_changed_handles() {
    for existing_handle in [false, true] {
        let root = std::env::temp_dir().join(format!(
            "mp11-vault-rollback-{:016x}",
            rand::random::<u64>()
        ));
        let registry = CharioxCredentialRegistry::new(root.clone());
        let credential = UserCredentialConfig {
            id: "handle".into(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "target".into(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        };
        if existing_handle {
            registry
                .upsert(UserCredentialConfig {
                    source: UserCredentialSourceConfig::Vault {
                        key: "previous-handle-key".into(),
                    },
                    ..credential.clone()
                })
                .unwrap();
        }
        let store = Arc::new(RegistryFailVault {
            memory: MemoryVaultStore::default(),
            fail_destination: Mutex::new(Some(registry.path_for("handle").unwrap())),
        });
        store
            .memory
            .set_secret("test", "target", "synthetic-prior-target")
            .unwrap();
        let service = RuntimeSecretService::with_vault_store(Vec::new(), "test", store.clone());
        let result = service.upsert_vault_backed_credential_with_secret(
            &registry,
            credential,
            "synthetic-replacement",
            true,
        );
        assert!(result.is_err());
        let restored = store.get_secret("test", "target").ok();
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(
            restored.as_deref(),
            Some("synthetic-prior-target"),
            "target Vault key was not restored"
        );
    }
}

#[test]
fn mp11_vault_snapshot_read_failure_does_not_authorize_a_write() {
    let root = std::env::temp_dir().join(format!(
        "mp11-vault-read-failure-{:016x}",
        rand::random::<u64>()
    ));
    let registry = CharioxCredentialRegistry::new(root.clone());
    let store = Arc::new(WriteOnlyVaultStore::default());
    let service = RuntimeSecretService::with_vault_store(Vec::new(), "test", store.clone());
    let result = service.upsert_vault_backed_credential_with_secret(
        &registry,
        UserCredentialConfig {
            id: "handle".into(),
            description: None,
            source: UserCredentialSourceConfig::Vault {
                key: "target".into(),
            },
            allowed_hosts: Vec::new(),
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        },
        "synthetic",
        true,
    );
    let unchanged = store.secrets.lock().unwrap().is_empty();
    if root.exists() {
        std::fs::remove_dir_all(root).unwrap();
    }
    assert!(
        result.is_err(),
        "snapshot read failure was treated as absence"
    );
    assert!(unchanged, "read failure still wrote a Vault key");
}

#[derive(Debug)]
struct Mp11RollbackRefusingVault {
    memory: MemoryVaultStore,
    destination: PathBuf,
    writes: std::sync::atomic::AtomicUsize,
}
impl CredentialVaultStore for Mp11RollbackRefusingVault {
    fn get_secret(&self, service: &str, key: &str) -> Result<String, DaemonError> {
        self.memory.get_secret(service, key)
    }
    fn find_secret(&self, service: &str, key: &str) -> Result<Option<String>, DaemonError> {
        self.memory.find_secret(service, key)
    }
    fn set_secret(&self, service: &str, key: &str, value: &str) -> Result<(), DaemonError> {
        if self
            .writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            > 0
        {
            return Err(secret_error("synthetic", "restore refused".into()));
        }
        self.memory.set_secret(service, key, value)?;
        std::fs::create_dir_all(&self.destination).unwrap();
        Ok(())
    }
    fn delete_secret(&self, service: &str, key: &str) -> Result<(), DaemonError> {
        self.memory.delete_secret(service, key)
    }
}
#[test]
fn mp11_vault_rollback_failure_is_explicit_and_does_not_keep_replacement_cached() {
    let root = std::env::temp_dir().join(format!(
        "mp11-rollback-refused-{:016x}",
        rand::random::<u64>()
    ));
    let registry = CharioxCredentialRegistry::new(root.clone());
    let store = Arc::new(Mp11RollbackRefusingVault {
        memory: MemoryVaultStore::default(),
        destination: registry.path_for("handle").unwrap(),
        writes: Default::default(),
    });
    store
        .memory
        .set_secret("test", "target", "synthetic-before")
        .unwrap();
    let service = RuntimeSecretService::with_vault_store(Vec::new(), "test", store);
    let error = service
        .upsert_vault_backed_credential_with_secret(
            &registry,
            UserCredentialConfig {
                id: "handle".into(),
                description: None,
                source: UserCredentialSourceConfig::Vault {
                    key: "target".into(),
                },
                allowed_hosts: Vec::new(),
                allowed_uses: vec![UserCredentialUse::Browser],
                injection: UserCredentialInjectionConfig::Browser,
                metadata: None,
            },
            "synthetic-after",
            true,
        )
        .unwrap_err();
    let cache_key = service.vault_cache_key("target").unwrap();
    let cached = cached_vault_secret(cache_key).unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(error
        .to_string()
        .contains("Vault rollback failed; recovery required"));
    assert!(
        cached.is_none(),
        "failed rollback kept a replacement credential cached"
    );
}

// MP-11: dev identity creation is internal, stable, scoped to the kernel, and never rotates on a read error.
#[test]
fn app_dev_key_stays_in_the_vault_and_invalid_storage_is_not_replaced() {
    let vault = Arc::new(MemoryVaultStore::default());
    let service = RuntimeSecretService::with_vault_store(Vec::new(), "app-dev-test", vault.clone());
    let first = service
        .app_dev_signing_key("kernel-a")
        .unwrap()
        .verifying_key();
    assert_eq!(
        service
            .app_dev_signing_key("kernel-a")
            .unwrap()
            .verifying_key(),
        first
    );
    assert_ne!(
        service
            .app_dev_signing_key("kernel-b")
            .unwrap()
            .verifying_key(),
        first
    );
    assert_eq!(vault.secrets.lock().unwrap().len(), 2);
    for value in vault.secrets.lock().unwrap().values_mut() {
        *value = "invalid-test-value".into();
    }
    assert!(service.app_dev_signing_key("kernel-a").is_err());
    assert_eq!(vault.secrets.lock().unwrap().len(), 2);
    assert!(vault
        .secrets
        .lock()
        .unwrap()
        .values()
        .all(|value| value == "invalid-test-value"));
}

#[test]
fn a_host_port_entry_matches_the_scheme_default_port_and_only_that_port() {
    let service = |hosts: &[&str]| {
        RuntimeSecretService::new(vec![UserCredentialConfig {
            id: "demo".to_string(),
            description: None,
            source: UserCredentialSourceConfig::Env {
                name: "CHARIOX_TEST_SECRET_UNUSED".to_string(),
            },
            allowed_hosts: hosts.iter().map(|host| host.to_string()).collect(),
            allowed_uses: vec![UserCredentialUse::Http],
            injection: UserCredentialInjectionConfig::Header {
                name: "authorization".to_string(),
                value: "Bearer ${secret}".to_string(),
            },
            metadata: None,
        }])
    };
    let allowed = |hosts: &[&str], url: &str| {
        let service = service(hosts);
        let credential = service.credential("demo").unwrap();
        service
            .ensure_host_allowed(credential, &url::Url::parse(url).unwrap())
            .is_ok()
    };
    // The URL parser drops a scheme's default port; the entry may still name it.
    assert!(allowed(
        &["api.example.com:443"],
        "https://api.example.com/v1"
    ));
    assert!(allowed(
        &["api.example.com:443"],
        "https://api.example.com:443/v1"
    ));
    assert!(allowed(&["localhost:80"], "http://localhost/v1"));
    assert!(allowed(&["localhost:8080"], "http://localhost:8080/v1"));
    assert!(allowed(&["api.example.com"], "https://api.example.com/v1"));
    assert!(allowed(
        &["api.example.com"],
        "https://api.example.com:8443/v1"
    ));
    // The named port is a restriction, not a spelling.
    assert!(!allowed(
        &["api.example.com:443"],
        "https://api.example.com:8443/v1"
    ));
    assert!(!allowed(
        &["api.example.com:443"],
        "http://api.example.com/v1"
    ));
    assert!(!allowed(&["localhost:80"], "http://localhost:8080/v1"));
    assert!(!allowed(&["localhost:8080"], "http://localhost/v1"));
    assert!(!allowed(
        &["api.example.com:443"],
        "https://evil.example.net/v1"
    ));
}

#[test]
fn totp_inputs_compute_codes_instead_of_returning_the_seed() {
    let seed = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    let credential: UserCredentialConfig = serde_json::from_value(serde_json::json!({
        "id":"totp-test", "source":{"type":"vault","key":"totp-test"},
        "allowed_hosts":["example.com"], "allowed_uses":["browser","pty"],
        "injection":{"kind":"totp","algorithm":"sha1","digits":8,"period_s":30}
    }))
    .expect("TOTP is a supported credential kind");
    let store = Arc::new(MemoryVaultStore::default());
    store.set_secret("totp-test", "totp-test", seed).unwrap();
    let service = RuntimeSecretService::with_vault_store(vec![credential], "totp-test", store);
    let browser = service
        .browser_secret_input_for_target_url("totp-test", "https://example.com/login")
        .unwrap();
    assert!(
        browser.len() == 8 && browser.bytes().all(|c| c.is_ascii_digit()),
        "browser receives only a computed code"
    );
    assert!(service.terminal_secret_input("totp-test").unwrap().len() == 8);
    assert!(service
        .browser_secret_input_for_target_url("totp-test", "https://other.example/login")
        .is_err());
    let handles = serde_json::to_string(&service.list_handles()).unwrap();
    assert!(!handles.contains(seed) && !handles.contains(&browser));
}

mod factors;

#[test]
fn http_mcp_resolves_site_bound_vault_credentials_only_for_the_registered_origin() {
    use crate::mcp::CharioxMcpServerConfig;
    let credential: UserCredentialConfig = serde_json::from_value(serde_json::json!({
        "id": "hosted-mcp", "source": {"type": "vault", "key": "hosted-mcp"},
        "allowed_hosts": ["mcp.example.com"], "allowed_uses": ["mcp"],
        "injection": {"kind": "env", "name": "MCP_KEY"},
        "metadata": {"use_binding": {"target": {"kind": "site", "origin": "https://mcp.example.com"}}}
    })).unwrap();
    let vault = Arc::new(MemoryVaultStore::default());
    vault
        .set_secret("mcp-test", "hosted-mcp", "test-mcp-secret")
        .unwrap();
    let service =
        RuntimeSecretService::with_vault_store(vec![credential.clone()], "mcp-test", vault.clone());
    let config = |url: &str| {
        serde_json::from_value::<CharioxMcpServerConfig>(serde_json::json!({
            "name": "hosted-mcp", "transport": {"type": "streamable_http", "url": url,
                "bearer_token_credential": "hosted-mcp",
                "credential_http_headers": {"X-Project-Key": {"credential": "hosted-mcp"}}}
        }))
        .unwrap()
    };
    let resolved = config("https://mcp.example.com/mcp")
        .resolve_credential_bindings(&service)
        .expect("the registered endpoint matches the Vault destination");
    let crate::mcp::CharioxMcpTransportConfig::StreamableHttp { http_headers, .. } =
        resolved.transport
    else {
        panic!("HTTP transport")
    };
    assert!(http_headers
        .get("Authorization")
        .is_some_and(|value| value == "Bearer test-mcp-secret"));
    assert!(http_headers
        .get("X-Project-Key")
        .is_some_and(|value| value == "test-mcp-secret"));
    for url in [
        "https://other.example.com/mcp",
        "https://mcp.example.com:8443/mcp",
        "http://mcp.example.com/mcp",
    ] {
        assert!(
            config(url).resolve_credential_bindings(&service).is_err(),
            "{url}"
        );
    }
    assert!(
        service.resolve_mcp_secret("hosted-mcp").is_err(),
        "stdio has no observed site destination"
    );
    let mut restricted = credential;
    restricted.allowed_uses = vec![UserCredentialUse::Http];
    let restricted = RuntimeSecretService::with_vault_store(vec![restricted], "mcp-test", vault);
    assert!(
        config("https://mcp.example.com/mcp")
            .resolve_credential_bindings(&restricted)
            .is_err(),
        "the entry must also permit MCP use"
    );
}

#[test]
fn wrong_origin_and_host_refusals_name_bound_and_requested_without_leaking_secrets() {
    use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
    let secret_canary = "ghp_Row88NeverAppearInAnyRefusal9911";
    let vault = Arc::new(MemoryVaultStore::default());
    vault.set_secret("row88", "gh-key", secret_canary).unwrap();
    let bound_http = UserCredentialConfig {
        id: "gh-bound".to_string(),
        description: Some("GitHub".to_string()),
        source: UserCredentialSourceConfig::Vault {
            key: "gh-key".to_string(),
        },
        allowed_hosts: vec!["https://github.com".to_string()],
        allowed_uses: vec![UserCredentialUse::Http],
        injection: UserCredentialInjectionConfig::Header {
            name: "Authorization".to_string(),
            value: "Bearer ${secret}".to_string(),
        },
        metadata: Some(UserCredentialMetadataConfig {
            use_binding: Some(VaultUseBinding {
                target: VaultUseTarget::site("https://github.com").unwrap(),
                value_kind: VaultValueKind::Secret,
                extra_targets: Vec::new(),
            }),
            created_by_kind: Some("owner_api_key".to_string()),
            ..Default::default()
        }),
    };
    let generated = UserCredentialConfig {
        id: "gen-legacy".to_string(),
        description: None,
        source: UserCredentialSourceConfig::Vault {
            key: "gh-key".to_string(),
        },
        allowed_hosts: vec!["https://github.com".to_string()],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: Some(UserCredentialMetadataConfig {
            created_by_kind: Some("vault_generate".to_string()),
            ..Default::default()
        }),
    };
    let captured = UserCredentialConfig {
        id: "cap-legacy".to_string(),
        description: None,
        source: UserCredentialSourceConfig::Vault {
            key: "gh-key".to_string(),
        },
        allowed_hosts: vec!["https://github.com".to_string()],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: Some(UserCredentialMetadataConfig {
            created_by_kind: Some("vault_capture".to_string()),
            ..Default::default()
        }),
    };
    let host_list = UserCredentialConfig {
        id: "hosts-legacy".to_string(),
        description: None,
        source: UserCredentialSourceConfig::Vault {
            key: "gh-key".to_string(),
        },
        allowed_hosts: vec!["github.com".to_string()],
        allowed_uses: vec![UserCredentialUse::Browser, UserCredentialUse::Connector],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: None,
    };
    let service = RuntimeSecretService::with_vault_store(
        vec![bound_http, generated, captured, host_list],
        "row88",
        vault,
    );

    let err = service
        .validate_http_request_target("gh-bound", "https://api.github.com/user")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("bound to https://github.com")
            && err.contains("requested https://api.github.com")
            && !err.contains(secret_canary),
        "{err}"
    );
    assert!(
        service
            .validate_http_request_target("gh-bound", "https://github.com/settings")
            .is_ok(),
        "exact bound origin must still succeed"
    );

    let err = service
        .browser_secret_input_for_target_url("gen-legacy", "https://api.github.com/login")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("bound to https://github.com")
            && err.contains("requested https://api.github.com")
            && !err.contains(secret_canary),
        "{err}"
    );

    let err = service
        .browser_secret_input_for_target_url("cap-legacy", "https://api.github.com/login")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("https://github.com")
            && err.contains("requested https://api.github.com")
            && !err.contains(secret_canary),
        "{err}"
    );

    let err = service
        .browser_secret_input_for_target_url("hosts-legacy", "https://api.github.com/login")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("not allowed for host `api.github.com`")
            && err.contains("bound to github.com")
            && err.contains("requested https://api.github.com")
            && !err.contains(secret_canary),
        "{err}"
    );

    let err = service
        .validate_app_tcp_account("hosts-legacy", &[("api.github.com".to_string(), 443)])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("not allowed for host `api.github.com`")
            && err.contains("bound to github.com")
            && !err.contains(secret_canary),
        "{err}"
    );
}

#[test]
fn oauth_client_lookup_finds_vault_new_secret_by_description_and_parses_google_json() {
    let google_json = r#"{"installed":{"client_id":"12345.apps.googleusercontent.com","client_secret":"GOCSPX-test-secret"}}"#;
    let vault = Arc::new(MemoryVaultStore::default());
    vault
        .set_secret(
            "oauth-test",
            "owner-bd1d799ce6d4c3d165b2ebd630c982aa",
            google_json,
        )
        .unwrap();
    let credential = UserCredentialConfig {
        id: "owner-bd1d799ce6d4c3d165b2ebd630c982aa".to_string(),
        description: Some("oauth-client-google".to_string()),
        source: UserCredentialSourceConfig::Vault {
            key: "owner-bd1d799ce6d4c3d165b2ebd630c982aa".to_string(),
        },
        allowed_hosts: vec![],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: None,
    };
    assert_eq!(
        vault
            .find_secret("oauth-test", "oauth-client-google")
            .unwrap(),
        None,
        "direct raw key is absent as in Vault -> New secret"
    );
    let service = RuntimeSecretService::with_vault_store(vec![credential], "oauth-test", vault);
    let raw = service
        .vault_secret_for_oauth_client("oauth-client-google")
        .unwrap()
        .expect("description-matched Vault entry must resolve");
    let parsed = crate::runtime::app_oauth::OAuthClientVaultConfig::parse(raw.as_str())
        .expect("Google installed JSON must parse");
    assert_eq!(parsed.client_id, "12345.apps.googleusercontent.com");
    assert_eq!(
        parsed.client_secret.as_deref().map(String::as_str),
        Some("GOCSPX-test-secret")
    );
}

#[test]
fn oauth_client_lookup_prefers_direct_key_then_id_then_exact_then_case_insensitive_description() {
    let vault_entry = |id: &str, desc: Option<&str>, key: &str| UserCredentialConfig {
        id: id.to_string(),
        description: desc.map(str::to_string),
        source: UserCredentialSourceConfig::Vault {
            key: key.to_string(),
        },
        allowed_hosts: vec![],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: None,
    };
    let env_entry = UserCredentialConfig {
        id: "env-google".to_string(),
        description: Some("oauth-client-google".to_string()),
        source: UserCredentialSourceConfig::Env {
            name: "UNUSED_ENV".to_string(),
        },
        allowed_hosts: vec![],
        allowed_uses: vec![UserCredentialUse::Env],
        injection: UserCredentialInjectionConfig::Env,
        metadata: None,
    };

    // Case-insensitive description matches when exact description is absent; env source is ignored.
    let vault = Arc::new(MemoryVaultStore::default());
    vault
        .set_secret("oauth-test", "owner-ci", "secret-ci")
        .unwrap();
    let ci_service = RuntimeSecretService::with_vault_store(
        vec![
            env_entry.clone(),
            vault_entry("owner-ci", Some("  OAuth-Client-Google  "), "owner-ci"),
            // Dangling direct-key metadata must not shadow a valid description match.
            vault_entry(
                "oauth-client-google",
                Some("dangling"),
                "oauth-client-google",
            ),
        ],
        "oauth-test",
        vault.clone(),
    );
    assert_eq!(
        ci_service
            .vault_secret_for_oauth_client("oauth-client-google")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("secret-ci")
    );

    // Exact trimmed description beats case-insensitive description.
    vault
        .set_secret("oauth-test", "owner-exact", "secret-exact")
        .unwrap();
    let exact_service = RuntimeSecretService::with_vault_store(
        vec![
            vault_entry("owner-ci", Some("OAuth-Client-Google"), "owner-ci"),
            vault_entry("owner-exact", Some(" oauth-client-google "), "owner-exact"),
        ],
        "oauth-test",
        vault.clone(),
    );
    assert_eq!(
        exact_service
            .vault_secret_for_oauth_client("oauth-client-google")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("secret-exact")
    );

    // Exact id pointing to another Vault key beats description.
    vault
        .set_secret("oauth-test", "custom-key", "secret-by-id")
        .unwrap();
    let id_service = RuntimeSecretService::with_vault_store(
        vec![
            vault_entry("owner-exact", Some("oauth-client-google"), "owner-exact"),
            vault_entry("oauth-client-google", Some("other"), "custom-key"),
        ],
        "oauth-test",
        vault.clone(),
    );
    assert_eq!(
        id_service
            .vault_secret_for_oauth_client("oauth-client-google")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("secret-by-id")
    );

    // Direct raw Vault key beats everything else.
    vault
        .set_secret("oauth-test", "oauth-client-google", "secret-direct")
        .unwrap();
    assert_eq!(
        id_service
            .vault_secret_for_oauth_client("oauth-client-google")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("secret-direct")
    );
}

#[test]
fn oauth_client_lookup_refuses_ambiguous_description_matches_without_leaking_secret() {
    let secret_a = "GOCSPX-secret-alpha-never-log";
    let secret_b = "GOCSPX-secret-beta-never-log";
    let vault = Arc::new(MemoryVaultStore::default());
    vault.set_secret("oauth-test", "owner-a", secret_a).unwrap();
    vault.set_secret("oauth-test", "owner-b", secret_b).unwrap();
    let entry = |id: &str| UserCredentialConfig {
        id: id.to_string(),
        description: Some("oauth-client-google".to_string()),
        source: UserCredentialSourceConfig::Vault {
            key: id.to_string(),
        },
        allowed_hosts: vec![],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: None,
    };
    let service = RuntimeSecretService::with_vault_store(
        vec![entry("owner-a"), entry("owner-b")],
        "oauth-test",
        vault,
    );
    let err = service
        .vault_secret_for_oauth_client("oauth-client-google")
        .expect_err("ambiguous description matches must be refused");
    let message = err.to_string();
    assert!(message.contains("multiple Vault entries match"));
    assert!(!message.contains(secret_a));
    assert!(!message.contains(secret_b));
}

#[test]
fn row_3134_resolve_and_validate_owner_vault_password_for_mail_tcp_endpoints() {
    use crate::config::{VaultUseBinding, VaultUseTarget, VaultValueKind};
    let secret_value = "standin-app-password-canary";
    let vault = Arc::new(MemoryVaultStore::default());
    vault
        .set_secret(
            "mail-test",
            "owner-11111111111111111111111111111111",
            secret_value,
        )
        .unwrap();
    vault
        .set_secret(
            "mail-test",
            "owner-22222222222222222222222222222222",
            "totp-canary",
        )
        .unwrap();
    let mail_password = UserCredentialConfig {
        id: "owner-11111111111111111111111111111111".to_string(),
        description: Some("standin-mail".to_string()),
        source: UserCredentialSourceConfig::Vault {
            key: "owner-11111111111111111111111111111111".to_string(),
        },
        allowed_hosts: vec!["https://127.0.0.1".to_string()],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Browser,
        metadata: Some(UserCredentialMetadataConfig {
            use_binding: Some(VaultUseBinding {
                target: VaultUseTarget::Site {
                    origin: "https://127.0.0.1".to_string(),
                },
                extra_targets: vec![],
                value_kind: VaultValueKind::Secret,
            }),
            created_by_kind: Some("owner_password".to_string()),
            ..Default::default()
        }),
    };
    let totp_entry = UserCredentialConfig {
        id: "owner-22222222222222222222222222222222".to_string(),
        description: Some("my-totp".to_string()),
        source: UserCredentialSourceConfig::Vault {
            key: "owner-22222222222222222222222222222222".to_string(),
        },
        allowed_hosts: vec!["https://127.0.0.1".to_string()],
        allowed_uses: vec![UserCredentialUse::Browser],
        injection: UserCredentialInjectionConfig::Totp(crate::config::TotpConfig::default()),
        metadata: Some(UserCredentialMetadataConfig {
            use_binding: Some(VaultUseBinding {
                target: VaultUseTarget::Totp {
                    origin: "https://127.0.0.1".to_string(),
                },
                extra_targets: vec![],
                value_kind: VaultValueKind::Secret,
            }),
            created_by_kind: Some("owner_totp".to_string()),
            ..Default::default()
        }),
    };
    let service = RuntimeSecretService::with_vault_store(
        vec![mail_password.clone(), totp_entry],
        "mail-test",
        vault.clone(),
    );

    // Owner-created Vault Password resolves by Name (`description`) and matches origin host for IMAP + SMTP.
    let resolved = service
        .resolve_app_tcp_account(
            "standin-mail",
            &[
                ("127.0.0.1".to_string(), 993),
                ("127.0.0.1".to_string(), 465),
            ],
        )
        .expect("owner Vault password must validate for matching mail endpoints");
    assert_eq!(resolved.id, mail_password.id);
    let (_, imap_secret) = service
        .app_tcp_account_secret(&resolved.id, "127.0.0.1", 993)
        .expect("IMAP secret lookup must succeed");
    assert_eq!(imap_secret.as_str(), secret_value);
    let (_, smtp_secret) = service
        .app_tcp_account_secret(&resolved.id, "127.0.0.1", 465)
        .expect("SMTP secret lookup must succeed");
    assert_eq!(smtp_secret.as_str(), secret_value);

    // A Vault entry with spaces/capitals in Name matches Mail's normalized slug too.
    let mut spaced = mail_password.clone();
    spaced.id = "owner-44444444444444444444444444444444".to_string();
    spaced.description = Some("My Fastmail".to_string());
    let spaced_service =
        RuntimeSecretService::with_vault_store(vec![spaced.clone()], "mail-test", vault.clone());
    let slug_resolved = spaced_service
        .resolve_app_tcp_account("my-fastmail", &[("127.0.0.1".to_string(), 993)])
        .expect("normalized Vault label slug must match owner entry description");
    assert_eq!(slug_resolved.id, spaced.id);

    // Wrong server host is refused without leaking secret.
    let wrong_host = service
        .resolve_app_tcp_account("standin-mail", &[("evil.example.test".to_string(), 993)])
        .expect_err("wrong host must be refused")
        .to_string();
    assert!(
        wrong_host.contains("not allowed for host `evil.example.test`"),
        "{wrong_host}"
    );
    assert!(!wrong_host.contains(secret_value));

    // Wrong Vault kind (2FA code) is refused.
    let wrong_kind = service
        .resolve_app_tcp_account("my-totp", &[("127.0.0.1".to_string(), 993)])
        .expect_err("2FA code must not bind as a mail password")
        .to_string();
    assert!(wrong_kind.contains("different use"), "{wrong_kind}");

    // Duplicate names are refused unambiguously.
    let mut dup = mail_password.clone();
    dup.id = "owner-33333333333333333333333333333333".to_string();
    let dup_service = RuntimeSecretService::with_vault_store(
        vec![mail_password.clone(), dup],
        "mail-test",
        vault,
    );
    let dup_err = dup_service
        .resolve_app_tcp_account("standin-mail", &[("127.0.0.1".to_string(), 993)])
        .expect_err("duplicate Vault names must be refused")
        .to_string();
    assert!(dup_err.contains("More than one Vault entry"), "{dup_err}");
    assert!(!dup_err.contains(secret_value));

    // Condition 2: website entry (example.com or mail.example.com) matches imap/smtp on same registered domain,
    // while multi-label suffixes, multi-tenant hosts, IP literals, and foreign domains stay isolated.
    let mut site_entry = mail_password;
    site_entry.id = "owner-55555555555555555555555555555555".to_string();
    site_entry.description = Some("example-mail".to_string());
    site_entry.allowed_hosts = vec!["https://mail.example.com".to_string()];
    let mut uk_entry = site_entry.clone();
    uk_entry.id = "owner-66666666666666666666666666666666".to_string();
    uk_entry.description = Some("uk-mail".to_string());
    uk_entry.allowed_hosts = vec!["https://mail.provider.co.uk".to_string()];
    let mut tenant_entry = site_entry.clone();
    tenant_entry.id = "owner-77777777777777777777777777777777".to_string();
    tenant_entry.description = Some("tenant-mail".to_string());
    tenant_entry.allowed_hosts = vec!["https://alice.github.io".to_string()];
    let mut id_entry = site_entry.clone();
    id_entry.id = "owner-88888888888888888888888888888888".to_string();
    id_entry.description = Some("id-mail".to_string());
    id_entry.allowed_hosts = vec!["https://alice.co.id".to_string()];
    let mut s3_entry = site_entry.clone();
    s3_entry.id = "owner-99999999999999999999999999999999".to_string();
    s3_entry.description = Some("s3-mail".to_string());
    s3_entry.allowed_hosts = vec!["https://alice.s3.amazonaws.com".to_string()];
    let domain_service = RuntimeSecretService::with_vault_store(
        vec![
            site_entry.clone(),
            uk_entry.clone(),
            tenant_entry.clone(),
            id_entry.clone(),
            s3_entry.clone(),
        ],
        "mail-test",
        Arc::new(MemoryVaultStore::default()),
    );
    assert_eq!(
        domain_service
            .resolve_app_tcp_account(
                "example-mail",
                &[
                    ("imap.example.com".to_string(), 993),
                    ("smtp.example.com".to_string(), 465),
                ],
            )
            .expect("same registered domain must match IMAP and SMTP")
            .id,
        site_entry.id
    );
    assert!(
        domain_service
            .resolve_app_tcp_account("example-mail", &[("imap.foreign.org".to_string(), 993)])
            .is_err(),
        "foreign registered domain must be refused"
    );
    assert_eq!(
        domain_service
            .resolve_app_tcp_account("uk-mail", &[("imap.provider.co.uk".to_string(), 993)])
            .expect("same 2-label public suffix registered domain must match")
            .id,
        uk_entry.id
    );
    assert!(
        domain_service
            .resolve_app_tcp_account("uk-mail", &[("imap.other.co.uk".to_string(), 993)])
            .is_err(),
        "different domain under .co.uk must be refused"
    );
    assert!(
        domain_service
            .resolve_app_tcp_account("tenant-mail", &[("bob.github.io".to_string(), 993)])
            .is_err(),
        "distinct tenant under github.io must be refused"
    );
    assert_eq!(
        domain_service
            .resolve_app_tcp_account("id-mail", &[("imap.alice.co.id".to_string(), 993)])
            .expect("same registrant under co.id must match")
            .id,
        id_entry.id
    );
    assert!(
        domain_service
            .resolve_app_tcp_account("id-mail", &[("bob.co.id".to_string(), 993)])
            .is_err(),
        "distinct registrant under co.id must be refused"
    );
    assert_eq!(
        domain_service
            .resolve_app_tcp_account(
                "s3-mail",
                &[("imap.alice.s3.amazonaws.com".to_string(), 993)]
            )
            .expect("same registrant under private suffix s3.amazonaws.com must match")
            .id,
        s3_entry.id
    );
    assert!(
        domain_service
            .resolve_app_tcp_account("s3-mail", &[("bob.s3.amazonaws.com".to_string(), 993)])
            .is_err(),
        "distinct tenant under private suffix s3.amazonaws.com must be refused"
    );
    assert_eq!(crate::secret::registrable_domain("co.id"), None);
    assert_eq!(crate::secret::registrable_domain("s3.amazonaws.com"), None);
}
