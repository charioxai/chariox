//! A phone call refusal reaches a client over the relay under its own code, with the plain sentence the person
//! reads and its retryability: never as a transport failure that wraps them.
use super::*;
use crate::local::{CallCommand, CallHandlerChoice, CallRequest};

fn owner() -> RelayCallerIdentity {
    RelayCallerIdentity {
        realm_id: "test".into(),
        subject: "client-alice".into(),
        subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
        expires_at_ms: u64::MAX,
        token_id: None,
        user_id: Some("alice".into()),
        public_key_thumbprint: None,
    }
}

#[tokio::test]
async fn a_call_refusal_keeps_its_code_its_sentence_and_its_retryability() {
    let root = crate::test_temp_dir::TestTempDir::new("relay-call-refusal");
    let mut config = crate::DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        relay_url: "wss://cloud-relay".into(),
        user_id: "alice".into(),
        realm_id: "test".into(),
        ..Default::default()
    });
    let at = |name: &str| Some(root.path().join(name).display().to_string());
    config.user_config.state.path = at("state.db");
    config.user_config.history.operational.path = at("history.db");
    config.user_config.artifacts.operational.root = at("artifacts");
    config.user_config.artifacts.operational.index_path = at("artifacts.db");
    let config = config.with_session_history_root(root.path().join("sessions"));
    let app = crate::DaemonApp::bootstrap(config).unwrap();
    let router =
        CommandRouter::with_interactive_capacity(Arc::new(tokio::sync::Mutex::new(app)), 8);
    let cache = CommandResultCache::default();
    let sequence = AtomicU64::new(1);
    let dispatch = |command: CallCommand, id: &str| {
        dispatch_relay_client_request(
            &router,
            &sequence,
            KernelCaller::for_relay_request(Some(owner())),
            LocalDaemonRequest::Call(CallRequest { command }),
            Some(id.into()),
            &cache,
            false,
        )
    };

    let RelayDispatchOutcome::RelayError(refused) = dispatch(
        CallCommand::Answer {
            call_id: "call-00000000000000a1".into(),
            handler: CallHandlerChoice::Agent {
                instruction: "Take a message.".into(),
            },
        },
        "agent-answers",
    )
    .await
    else {
        panic!("Agent answers without a call agent is refused")
    };
    assert_eq!(refused.code, "call_agent_unavailable");
    assert_eq!(refused.message, "Choose a call agent in Phone settings.");
    assert!(!refused.retryable);

    let RelayDispatchOutcome::RelayError(missing) = dispatch(
        CallCommand::Read {
            call_id: "call-00000000000000ff".into(),
            after_seq: 0,
        },
        "read-missing",
    )
    .await
    else {
        panic!("an unknown call is refused")
    };
    assert_eq!(missing.code, "call_not_found");
    assert_eq!(missing.message, "There is no such call.");
}
