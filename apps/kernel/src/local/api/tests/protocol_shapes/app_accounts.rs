//! GHA-1: the owner binds accounts to the credentialed destinations of an App.
use crate::local::*;
use serde_json::json;
use sha2::{Digest, Sha256};

#[test]
fn app_accounts_contract_snapshot() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let requests = [
        json!({"GrantAppAccount":{"installation_id":"github","account":"work","credential":"github","vault_credential_id":"cpy-1","allow":"write"}}),
        json!({"RevokeAppAccount":{"installation_id":"github","account":"work"}}),
        json!({"ListAppAccounts":{"installation_id":"github"}}),
    ];
    for value in &requests {
        let request: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), *value);
    }
    let responses = [json!({"AppAccounts":{"installation_id":"github",
        "credentials":[{"credential":"github","origin":"https://api.github.com","routes":40,"safety":"destructive"}],
        "accounts":[{"account":"work","credential":"github","vault_credential_id":"cpy-1","allow":"write","bound_at_ms":5}]}})];
    for value in &responses {
        let response: LocalDaemonResponse = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(response).unwrap(), *value);
    }
    let snapshot = json!({"local_protocol":LOCAL_DAEMON_PROTOCOL_VERSION,"requests":requests,"responses":responses});
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("app-accounts-1011.json")).unwrap();
    assert_eq!(snapshot, expected);
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "93b0a051b2e1eb4f80cbc9f0ce8a66268e9ca5cb36d767eed8dfa6a054be4837"
    );
    // The reply names a Vault entry by id and carries no value field at all.
    for forged in [
        json!({"GrantAppAccount":{"installation_id":"github","account":"work","credential":"github","vault_credential_id":"cpy-1","allow":"write","token":"ghp_x"}}),
        json!({"GrantAppAccount":{"installation_id":"github","account":"work","credential":"github","vault_credential_id":"cpy-1","allow":"root"}}),
        json!({"RevokeAppAccount":{"installation_id":"github","account":"work","owner":"someone-else"}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}

#[test]
fn app_oauth_host_ui_contract_roundtrip() {
    let requests = [
        json!({"StartAppOAuth":{
            "installation_id":"inst-mail",
            "provider_id":"google",
            "vault_credential_id":"mail-oauth-google-work",
            "scopes":["https://mail.google.com/"],
            "tcp_endpoints":[{"host":"imap.gmail.com","port":993}],
            "login_hint":"alice@gmail.com",
            "present_in_session_id":"room-1",
            "bind_on_complete":{"account":"work","credential":"mail-account","allow":"write"}
        }}),
        json!({"GetAppOAuthStatus":{"flow_id":"oauth-123"}}),
        json!({"CancelAppOAuth":{"flow_id":"oauth-123"}}),
    ];
    for value in &requests {
        let request: LocalDaemonRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(request).unwrap(), *value);
    }
    let response = json!({"AppOAuthFlow":{
        "flow_id":"oauth-123",
        "installation_id":"inst-mail",
        "provider_id":"google",
        "status":"completed",
        "authorization_url":"https://accounts.google.com/o/oauth2/v2/auth",
        "redirect_uri":"http://127.0.0.1:43210/callback",
        "vault_credential_id":"mail-oauth-google-work",
        "binding_status":"bound",
        "bound_account":{
            "account":"work",
            "credential":"mail-account",
            "vault_credential_id":"mail-oauth-google-work",
            "allow":"write",
            "bound_at_ms":42,
            "auth_kind":"oauth2",
            "tcp_endpoints":[{"host":"imap.gmail.com","port":993}]
        }
    }});
    let parsed: LocalDaemonResponse = serde_json::from_value(response.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), response);

    for forged in [
        json!({"StartAppOAuth":{"installation_id":"inst-mail","provider_id":"google","vault_credential_id":"v","client_secret":"secret"}}),
        json!({"CancelAppOAuth":{"flow_id":"oauth-123","owner":"other"}}),
    ] {
        assert!(serde_json::from_value::<LocalDaemonRequest>(forged).is_err());
    }
}
