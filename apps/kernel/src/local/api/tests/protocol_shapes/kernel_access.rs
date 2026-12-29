// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::local::{KernelConnectionClass, PasskeyPrompt, PasskeyPromptKind};
use crate::runtime::state::{critical_approval_audit_payload, PASSKEY_ALREADY_ANSWERED};
use crate::transport::kernel_protocol::KernelEvent;

#[test]
fn sudo_protocol_487_window_extension_and_session_status_shapes() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let turn = crate::local::KernelSudoTurn {
        limit_grant: None,
        entry_id: "sudo:one".into(),
        session_id: "s".into(),
        agent_id: "a".into(),
        owner_user_id: "local".into(),
        terminal_id: "terminal".into(),
        requester: None,
        prompt_id: Some("turn-one".into()),
        provider_run_id: Some("run-one".into()),
        task_id: Some("sudo:one".into()),
        duration_minutes: 120,
        expires_at_ms: Some(7_200_000),
        revision: 2,
        warning_sent: false,
        deadline: Some(std::time::Instant::now()),
        placement: None,
    };
    let extend = LocalDaemonRequest::ExtendKernelSudo(crate::local::ExtendKernelSudoRequest {
        session_id: "s".into(),
        attachment_id: "terminal".into(),
        entry_id: "sudo:one".into(),
        revision: 2,
    });
    let mut session = crate::session::RuntimeSession::new(
        "s",
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "daemon",
    );
    session.set_sudo_windows(vec![turn.clone()]);
    let snapshot = serde_json::json!({"kind": PasskeyPromptKind::Sudo, "turn": turn, "extend": extend,
        "extended": LocalDaemonResponse::KernelSudoExtended { turn: turn.clone() },
        "sudo_windows": serde_json::to_value(&session).unwrap()["sudo_windows"]});
    // The monotonic deadline is kernel memory only and never serialized.
    assert!(snapshot["turn"].get("deadline").is_none());
    assert!(snapshot["turn"].get("token").is_none());
    let digest = Sha256::digest(serde_json::to_vec(&snapshot).unwrap());
    assert_eq!(
        format!("{digest:x}"),
        "256bc3e160c1813a1255ad56fbf2ab952598b25e81d9e7db13933eaec552f956"
    );
}

#[test]
fn kernel_access_lifetime_config_is_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let response = LocalDaemonResponse::UserConfig {
        path: "/state/config.toml".into(),
        config: crate::config::CharioxUserConfig::default(),
    };
    let wire = serde_json::to_value(&response).unwrap();
    let lifetimes = &wire["UserConfig"]["config"]["kernel_access"];
    assert_eq!(
        lifetimes,
        &serde_json::json!({
            "grant_default_minutes": 480,
            "grant_max_minutes": 1440,
            "grant_extend_notice_minutes": 5,
            "request_timeout_minutes": 10,
        })
    );
    let digest = Sha256::digest(serde_json::to_vec(lifetimes).unwrap());
    assert_eq!(
        format!("{digest:x}"),
        "f8aaa273db488ebb9318507d59428ede59b5a75e8b2bb560ca2122a556a6c369"
    );
}

/// Exhaustive, so a new class fails to compile here until it is versioned.
fn wire_name(class: KernelConnectionClass) -> &'static str {
    match class {
        KernelConnectionClass::Terminal => "terminal",
        KernelConnectionClass::ExternalAgent => "external_agent",
        KernelConnectionClass::KernelAgent => "kernel_agent",
        KernelConnectionClass::Host => "host",
        KernelConnectionClass::RelayPeer => "relay_peer",
        KernelConnectionClass::Unauthenticated => "unauthenticated",
    }
}

#[test]
fn kernel_connection_classes_and_their_audit_attribution_are_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let classes = [
        KernelConnectionClass::Terminal,
        KernelConnectionClass::ExternalAgent,
        KernelConnectionClass::KernelAgent,
        KernelConnectionClass::Host,
        KernelConnectionClass::RelayPeer,
        KernelConnectionClass::Unauthenticated,
    ];
    let vocabulary = serde_json::to_value(classes).unwrap();
    assert_eq!(
        vocabulary,
        serde_json::json!(classes.map(wire_name)),
        "the wire vocabulary is fixed"
    );
    for class in classes {
        assert_eq!(
            serde_json::from_value::<KernelConnectionClass>(serde_json::json!(wire_name(class)))
                .unwrap(),
            class
        );
    }
    // Protocol 412: only admitted terminals may submit a passkey.
    assert_eq!(
        classes.map(KernelConnectionClass::may_submit_passkey),
        [true, false, false, false, false, false]
    );

    let audit = critical_approval_audit_payload(
        "local",
        "decision",
        "verified",
        Some(5),
        Some(KernelConnectionClass::Terminal),
    );
    assert_eq!(
        audit,
        serde_json::json!({
            "owner": "local", "interaction_id": "decision", "outcome": "verified",
            "remember_minutes": 5, "connection_class": "terminal",
        })
    );
    // The kernel's own callers have no connection, so no class.
    let internal = critical_approval_audit_payload("local", "decision", "missing", None, None);
    assert!(internal["connection_class"].is_null());

    let snapshot = serde_json::json!({"classes": vocabulary, "audit": audit, "internal": internal});
    let digest = Sha256::digest(serde_json::to_vec(&snapshot).unwrap());
    assert_eq!(
        format!("{digest:x}"),
        "947eca667500d33980960f533e1e35e66ff9dc57c50189afcc1cc8671976bfa4"
    );
}

#[test]
fn passkey_prompts_and_their_popup_event_are_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let prompt = |session_alias: Option<&str>, interaction_id: &str| PasskeyPrompt {
        kind: PasskeyPromptKind::CriticalApproval,
        sudo_request: None,
        requester: None,
        session_id: "session-1".into(),
        session_alias: session_alias.map(str::to_owned),
        interaction_id: interaction_id.into(),
        title: "Approve App action".into(),
        message: "An App asks to perform a protected action.".into(),
        approve_choice_id: "approve".into(),
        refuse_choice_id: "deny".into(),
        requested_at_ms: 1_000,
        expires_at_ms: 301_000,
        app_install: None,
        term: None,
        lifetime_minutes: None,
        max_lifetime_minutes: None,
    };
    let event = KernelEvent::PasskeyPromptsChanged {
        kernel_now_ms: 1234,
        closed: vec![],
        prompts: vec![
            prompt(Some("Payments"), "app_validation_op-1"),
            prompt(None, "app_validation_op-2"),
        ],
    };
    let wire = serde_json::to_value(&event).unwrap();
    let expected = |alias: Option<&str>, interaction_id: &str| {
        let mut value = serde_json::json!({
            "kind": "critical_approval",
            "session_id": "session-1",
            "interaction_id": interaction_id,
            "title": "Approve App action",
            "message": "An App asks to perform a protected action.",
            "approve_choice_id": "approve",
            "refuse_choice_id": "deny",
            "requested_at_ms": 1_000,
            "expires_at_ms": 301_000,
        });
        if let Some(alias) = alias {
            value["session_alias"] = serde_json::json!(alias);
        }
        value
    };
    assert_eq!(
        wire,
        serde_json::json!({
            "event": "passkey_prompts_changed", "kernel_now_ms": 1234, "closed": [],
            "prompts": [
                expected(Some("Payments"), "app_validation_op-1"),
                expected(None, "app_validation_op-2"),
            ],
        })
    );
    assert_eq!(
        serde_json::from_value::<KernelEvent>(wire.clone()).unwrap(),
        event
    );
    // An empty set closes every popup.
    let closed = serde_json::to_value(KernelEvent::PasskeyPromptsChanged {
        prompts: vec![],
        kernel_now_ms: 1234,
        closed: vec![],
    })
    .unwrap();
    assert_eq!(
        closed,
        serde_json::json!({"event": "passkey_prompts_changed", "prompts": [], "kernel_now_ms": 1234, "closed": []})
    );
    // A later answer to an answered prompt is refused with this code.
    assert_eq!(PASSKEY_ALREADY_ANSWERED, "PASSKEY_ALREADY_ANSWERED");

    let snapshot = serde_json::json!({
        "event": wire,
        "closed": closed,
        "already_answered": PASSKEY_ALREADY_ANSWERED,
    });
    let digest = Sha256::digest(serde_json::to_vec(&snapshot).unwrap());
    assert_eq!(
        format!("{digest:x}"),
        "d764a65dbd4879191cd96b35887b4aa69859628ab4363ff95413ae3fc28761b3"
    );
}

#[test]
fn local_kernel_access_protocol_451_has_no_session_scope_or_bearer() {
    use crate::local::{
        KernelAccessGrant, ListKernelAccessGrantsRequest, RequestKernelAccessRequest,
        RevokeKernelAccessGrantRequest,
    };
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let grant = KernelAccessGrant {
        covered: Vec::new(),
        covered_jobs: Vec::new(),
        grant_id: "g".into(),
        owner_user_id: "local".into(),
        holder_pid: 42,
        holder_executable: "/usr/bin/agent".into(),
        holder_harness: Some("claude".into()),
        term: crate::local::KernelAccessTerm::Minutes(30),
        expires_at_ms: Some(1_801_000),

        durable_identity_id: None,
    };
    // A holder the kernel cannot attribute to a provider harness says nothing about it.
    assert_eq!(
        serde_json::to_value(&grant).unwrap()["holder_harness"],
        "claude"
    );
    assert!(serde_json::to_value(KernelAccessGrant {
        covered: Vec::new(),
        holder_harness: None,
        ..grant.clone()
    })
    .unwrap()
    .get("holder_harness")
    .is_none());
    let until_exit_grant = KernelAccessGrant {
        covered: Vec::new(),
        grant_id: "g2".into(),
        term: crate::local::KernelAccessTerm::UntilHolderExits,
        expires_at_ms: None,
        ..grant.clone()
    };
    let requests = [
        LocalDaemonRequest::RequestKernelAccess(RequestKernelAccessRequest {
            reason: None,
            holder_pid: Some(42),
            no_wait: false,
            term: Some(crate::local::KernelAccessTerm::Minutes(30)),

            durable: false,
            reattach_only: false,
        }),
        LocalDaemonRequest::RequestKernelAccess(RequestKernelAccessRequest {
            reason: None,
            holder_pid: Some(42),
            no_wait: false,
            term: Some(crate::local::KernelAccessTerm::UntilHolderExits),

            durable: false,
            reattach_only: false,
        }),
        LocalDaemonRequest::RequestKernelAccess(RequestKernelAccessRequest {
            reason: None,
            holder_pid: Some(42),
            no_wait: false,
            term: None,

            durable: false,
            reattach_only: false,
        }),
        LocalDaemonRequest::ListKernelAccessGrants(ListKernelAccessGrantsRequest {}),
        LocalDaemonRequest::RevokeKernelAccessGrant(RevokeKernelAccessGrantRequest {
            grant_id: Some("g".into()),
        }),
        LocalDaemonRequest::RevokeKernelAccessGrant(RevokeKernelAccessGrantRequest {
            grant_id: None,
        }),
        LocalDaemonRequest::RenewKernelSudoRequester(
            crate::local::RenewKernelSudoRequesterRequest {},
        ),
    ];
    let responses = [
        LocalDaemonResponse::KernelAccessGranted {
            grant: grant.clone(),
        },
        LocalDaemonResponse::KernelAccessGrantsListed {
            grants: vec![grant, until_exit_grant],
            sudo_turns: vec![],
            durable_identities: vec![],
        },
        LocalDaemonResponse::KernelAccessRevoked { revoked: 1 },
        LocalDaemonResponse::KernelSudoRequesterRenewed { renewed: true },
        LocalDaemonResponse::KernelAccessDecisionResponded {
            interaction_id: "g-grant".into(),
        },
    ];
    for request in &requests {
        assert_eq!(
            serde_json::from_value::<LocalDaemonRequest>(serde_json::to_value(request).unwrap())
                .unwrap(),
            *request
        );
    }
    for response in &responses {
        assert_eq!(
            serde_json::from_value::<LocalDaemonResponse>(serde_json::to_value(response).unwrap())
                .unwrap(),
            *response
        );
    }
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({"RequestKernelAccess": {
            "holder_pid": 42, "session_id": "obsolete"
        }}))
        .is_err(),
        "451 rejects session-scoped clients"
    );
    assert_eq!(
        serde_json::to_value(LocalDaemonRequest::RenewKernelSudoRequester(
            crate::local::RenewKernelSudoRequesterRequest {}
        ))
        .unwrap(),
        serde_json::json!({"RenewKernelSudoRequester": {}})
    );
    // 568 replaced the lifetime by a term; the old field is refused, not ignored.
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(serde_json::json!({"RequestKernelAccess": {
            "holder_pid": 42, "lifetime_minutes": 30
        }}))
        .is_err(),
        "568 rejects the removed lifetime_minutes"
    );
    // Wire spelling of the term, and of the answer that chooses it.
    assert_eq!(
        serde_json::to_value(crate::local::KernelAccessTerm::Minutes(30)).unwrap(),
        serde_json::json!({"minutes": 30})
    );
    assert_eq!(
        serde_json::to_value(crate::local::KernelAccessTerm::UntilHolderExits).unwrap(),
        serde_json::json!("until_holder_exits")
    );
    assert_eq!(
        crate::local::KernelAccessTerm::from_reply("until_exit"),
        Some(crate::local::KernelAccessTerm::UntilHolderExits)
    );
    assert_eq!(
        crate::local::KernelAccessTerm::from_reply("45"),
        Some(crate::local::KernelAccessTerm::Minutes(45))
    );
    assert_eq!(crate::local::KernelAccessTerm::from_reply("soon"), None);
    let snapshot = serde_json::json!({ "requests": requests, "responses": responses,
        "kinds": [PasskeyPromptKind::AccessGrant, PasskeyPromptKind::AccessExtension] });
    let digest = Sha256::digest(serde_json::to_vec(&snapshot).unwrap());
    assert_eq!(
        format!("{digest:x}"),
        "546509802affc87d8240d5c2bf3154d4f783ba5c049afc57af16a095a4f36619"
    );
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"RequestKernelAccess": {
            "session_id": "s", "holder_pid": 42, "bearer_token": "forbidden"
        }})
    )
    .is_err());
}

#[test]
fn external_sudo_protocol_415_is_versioned_and_accepts_no_credentials() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::RequestKernelSudo(crate::local::RequestKernelSudoRequest {
        agent_id: "a".into(),
        prompt: "full\nprompt".into(),
    });
    let response = LocalDaemonResponse::KernelSudoRequested {
        agent_id: "a".into(),
    };
    let snapshot = serde_json::json!({"request":request, "response":response});
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "f29d8b3bee3e4796114213933a289d0f7cb10bdc95d937128eeba3bc44243f09"
    );
    for field in ["passkey", "token", "holder_pid", "session_id"] {
        let mut forged = serde_json::json!({"agent_id":"a", "prompt":"task"});
        forged[field] = serde_json::json!("forged");
        assert!(serde_json::from_value::<crate::local::RequestKernelSudoRequest>(forged).is_err());
    }
}

#[test]
fn external_sudo_requester_and_host_terminal_attribution_are_versioned() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let turn: crate::local::KernelSudoTurn = serde_json::from_value(serde_json::json!({"entry_id":"sudo:external","session_id":"s","agent_id":"a","owner_user_id":"local","terminal_id":"host-terminal","prompt_id":"prompt","provider_run_id":"run","requester":{"grant_id":"grant","owner_user_id":"local","holder_pid":123,"holder_executable":"/fixture/external","term":{"minutes":30},"expires_at_ms":123456}})).unwrap();
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&serde_json::to_value(&turn).unwrap()).unwrap())
        ),
        "fa17f728b3b00e7af2382cab1ed18696367b397f0c1fcb0eadcdd91c55163d4c"
    );
}

/// MP-08/MP-09/MP-10/MP-11 A10: the home's leased sudo fence is one peer
/// request bound to relay peer protocol 83; its wire carries no credential.
#[test]
fn leased_sudo_fence_is_bound_to_relay_peer_protocol_83() {
    use crate::transport::relay_peer::*;
    assert_eq!(
        RELAY_PEER_PROTOCOL_VERSION,
        crate::test_support::expected_relay_peer_protocol_version()
    );
    assert_eq!(
        crate::runtime::state::LEASED_SUDO_PEER_PROTOCOL_VERSION,
        MINIMUM_RELAY_PEER_RUNTIME_VERSION
    );
    let request = RelayPeerRequest::UpdateLeasedSudo {
        leased_agent_id: "leased-1".into(),
        home_prompt_id: "prompt-1".into(),
        grant: LeasedSudoGrant {
            entry_id: "sudo:0123".into(),
            revision: 2,
            remaining_ms: 3_600_000,
            initial: true,
        },
    };
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        serde_json::json!({"kind":"update_leased_sudo",
            "leased_agent_id":"leased-1","home_prompt_id":"prompt-1",
            "grant":{"entry_id":"sudo:0123","revision":2,"remaining_ms":3_600_000,"initial":true}
        })
    );
    assert_eq!(
        serde_json::to_value(RelayPeerResponse::LeasedSudoUpdated).unwrap(),
        serde_json::json!({"kind":"leased_sudo_updated"})
    );
}

// MP-08 / MP-10 / MP-11: shared interaction/event wire identity, including u64 precision.
#[test]
fn access_requester_protocol_470_shape_and_hash() {
    use crate::local::KernelAccessRequester;
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let requester: KernelAccessRequester = serde_json::from_value(serde_json::json!({"executable": "/opt/codex", "pid": 42, "process_start_id": "18446744073709551615", "process_exec_version": 7, "provider_harness": "codex"})).unwrap();
    let interaction: crate::session::RuntimeInteraction = serde_json::from_value(serde_json::json!({"surface":"card", "card_type":"kernel_access_grant", "id": "g-grant", "kernel_operation_id": "access-grant:g", "kind": "permission", "level": "warning", "title": "Grant external agent access", "message": "Display only", "choices": [{"id": "refuse", "label": "Refuse", "reply": "refuse"}, {"id": "approve", "label": "Approve", "reply": "approve", "requires_passkey": true}], "timeout_sec": 300, "requested_at_ms": 1000, "requester": {"executable": "/opt/codex", "pid": 42, "process_start_id": "18446744073709551615", "process_exec_version": 7, "provider_harness": "codex"}})).unwrap();
    assert_eq!(interaction.requester(), Some(&requester));
    let grant: PasskeyPrompt = serde_json::from_value(serde_json::json!({"kind": "access_grant", "session_id": "kernel-access", "interaction_id": "g-grant", "title": "External access", "message": "Display only", "approve_choice_id": "approve", "refuse_choice_id": "refuse", "requested_at_ms": 1000, "expires_at_ms": 301000, "term": {"minutes": 30}, "max_lifetime_minutes": 1440, "requester": {"executable": "/opt/codex", "pid": 42, "process_start_id": "18446744073709551615", "process_exec_version": 7, "provider_harness": "codex"}})).unwrap();
    let extension: PasskeyPrompt = serde_json::from_value(serde_json::json!({"kind": "access_extension", "session_id": "kernel-access", "interaction_id": "g-extension", "title": "External access", "message": "Display only", "approve_choice_id": "approve", "refuse_choice_id": "refuse", "requested_at_ms": 1000, "expires_at_ms": 301000, "term": {"minutes": 30}, "max_lifetime_minutes": 1440, "requester": {"executable": "/opt/codex", "pid": 42, "process_start_id": "18446744073709551615", "process_exec_version": 7, "provider_harness": "codex"}})).unwrap();
    let event = KernelEvent::PasskeyPromptsChanged {
        kernel_now_ms: 1234,
        closed: vec![],
        prompts: vec![grant, extension],
    };
    let snapshot = serde_json::json!({"interaction":interaction,"event":event,"harnesses":["codex", "claude", "opencode", "antigravity"]});
    for id in crate::provider::PROVIDER_IDS {
        let parsed: KernelAccessRequester = serde_json::from_value(serde_json::json!({
            "executable": "/opt/agent", "pid": 42, "process_start_id": "1",
            "process_exec_version": 0, "provider_harness": id
        }))
        .unwrap();
        assert_eq!(parsed.provider_harness.as_deref(), Some(id));
    }
    assert!(
        serde_json::from_value::<KernelAccessRequester>(serde_json::json!({
            "executable": "/opt/agent", "pid": 42, "process_start_id": "1",
            "process_exec_version": 0, "provider_harness": "vim"
        }))
        .is_err()
    );
    assert_eq!(
        snapshot["event"]["prompts"][0]["requester"],
        snapshot["interaction"]["requester"]
    );
    assert_eq!(
        snapshot["event"]["prompts"][0]["requester"],
        snapshot["event"]["prompts"][1]["requester"]
    );
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "86bacef9c8f996497867b9583da7fd0c87d7836cc6355e7e02419ce37260e937"
    );
    assert_eq!(
        serde_json::from_value::<KernelEvent>(serde_json::to_value(&event).unwrap()).unwrap(),
        event
    );
    // An old event stays compatible but supplies no trusted requester identity.
    let mut old = snapshot["event"]["prompts"][0].clone();
    old.as_object_mut().unwrap().remove("requester");
    assert!(serde_json::from_value::<PasskeyPrompt>(old)
        .unwrap()
        .requester
        .is_none());
    // The requester is output-only and cannot be forged by the Unix caller.
    assert!(
        serde_json::from_value::<crate::local::RequestKernelAccessRequest>(
            serde_json::json!({"holder_pid":42,"requester":requester})
        )
        .is_err()
    );
}

// MP-08 / MP-10 / MP-11: coordinator-allocated lifecycle and sudo presentation contract.
#[test]
fn sudo_presentation_and_authoritative_closure_protocol_538_shape_and_hash() {
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    assert_eq!(
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        crate::test_support::expected_relay_peer_protocol_version()
    );
    let snapshot = serde_json::json!({"sudo_request":{"requester_name":"Claude Code","agent_name":"Reviewer","session_name":"Payments","task_summary":"Review the release","task":"Review the release\nFull task","grant_id":"g","terminal_id":"t"},"kernel_now_ms":4001,"closed":[{"session_id":"s","interaction_id":"i","kind":"sudo","expires_at_ms":4000,"reason":"expired"},{"session_id":"s","interaction_id":"i","kind":"sudo","expires_at_ms":4000,"reason":"answered"},{"session_id":"s","interaction_id":"i","kind":"sudo","expires_at_ms":4000,"reason":"revoked"}]});
    let presentation: crate::local::SudoRequestPresentation =
        serde_json::from_value(snapshot["sudo_request"].clone()).unwrap();
    let closures: Vec<crate::local::PasskeyPromptClosure> =
        serde_json::from_value(snapshot["closed"].clone()).unwrap();
    assert_eq!(
        serde_json::to_value(presentation).unwrap(),
        snapshot["sudo_request"]
    );
    assert_eq!(serde_json::to_value(closures).unwrap(), snapshot["closed"]);
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "4a8c957ea27a395af0494a6d25ce19333f4eb9804d63991e88b60acef08dbd3b"
    );
}

// EXT-21 / EXT-24: a sandboxed requester cannot name a host pid, and status is about one holder.
#[test]
fn kernel_access_938_lets_the_kernel_pick_the_holder_own_no_wait_and_report_one_holder() {
    use crate::local::{
        GetKernelAccessStatusRequest, KernelAccessHolderState, KernelAccessStatus,
        KernelAccessStatusReason, RequestKernelAccessRequest,
    };
    use sha2::{Digest, Sha256};

    let snapshot: serde_json::Value =
        serde_json::from_str(include_str!("agent-kernel-access.json")).unwrap();
    assert_eq!(snapshot["local_protocol"], LOCAL_DAEMON_PROTOCOL_VERSION);
    let request = serde_json::to_value(LocalDaemonRequest::RequestKernelAccess(
        RequestKernelAccessRequest {
            reason: Some("Check the test kernel".into()),
            holder_pid: None,
            term: Some(crate::local::KernelAccessTerm::UntilHolderExits),
            no_wait: true,

            durable: false,
            reattach_only: false,
        },
    ))
    .unwrap();
    assert_eq!(request, snapshot["request"]);
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&request).unwrap())
        ),
        "b898a2e61dfcc5812330219bc691e213d6e53eda67e4770b15e67e7a2825acf3"
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonRequest>(
            serde_json::json!({"RequestKernelAccess": {}})
        )
        .unwrap(),
        LocalDaemonRequest::RequestKernelAccess(RequestKernelAccessRequest {
            reason: None,
            holder_pid: None,
            term: None,
            no_wait: false,

            durable: false,
            reattach_only: false,
        })
    );
    assert_eq!(
        serde_json::to_value(LocalDaemonRequest::GetKernelAccessStatus(
            GetKernelAccessStatusRequest {
                holder_pid: Some(42)
            }
        ))
        .unwrap(),
        serde_json::json!({"GetKernelAccessStatus": {"holder_pid": 42}})
    );
    assert!(
        serde_json::from_value::<LocalDaemonRequest>(
            serde_json::json!({"GetKernelAccessStatus": {"grant_id": "g"}})
        )
        .is_err(),
        "status names a holder, nothing else"
    );
    let status = LocalDaemonResponse::KernelAccessStatus {
        status: KernelAccessStatus {
            state: KernelAccessHolderState::Ended,
            holder_pid: 42,
            holder_executable: "/usr/bin/codex".into(),
            holder_harness: Some("codex".into()),
            grant: None,
            follows: None,
            reason: Some(KernelAccessStatusReason {
                code: "access_refused".into(),
                message: "the user refused access".into(),
            }),
            kernels: Vec::new(),
        },
    };
    let value = serde_json::to_value(&status).unwrap();
    assert_eq!(
        value,
        serde_json::json!({"KernelAccessStatus": {"status": {
            "state": "ended", "holder_pid": 42, "holder_executable": "/usr/bin/codex",
            "holder_harness": "codex",
            "reason": {"code": "access_refused", "message": "the user refused access"}
        }}})
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(value).unwrap(),
        status
    );
}

// Row 509: granted status lists this kernel and every gateway-reachable kernel covered by the grant/reach.
#[test]
fn kernel_access_1040_covered_kernels_shape_and_omission() {
    use crate::local::{
        GatewayKernelStatus, GatewayKernelVia, KernelAccessCoveredKernel, KernelAccessHolderState,
        KernelAccessStatus,
    };

    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let granted = LocalDaemonResponse::KernelAccessStatus {
        status: KernelAccessStatus {
            state: KernelAccessHolderState::Granted,
            holder_pid: 42,
            holder_executable: "/usr/bin/codex".into(),
            holder_harness: Some("codex".into()),
            grant: None,
            follows: None,
            reason: None,
            kernels: vec![
                KernelAccessCoveredKernel {
                    kernel_id: "k-local".into(),
                    name: "mac".into(),
                    reason: "local kernel covered by owner's agent reach".into(),
                    via: None,
                    status: Some(GatewayKernelStatus::Online),
                },
                KernelAccessCoveredKernel {
                    kernel_id: "k-rent".into(),
                    name: "gpu-box".into(),
                    reason:
                        "owner's kernel covered by owner's agent reach (no new approval needed)"
                            .into(),
                    via: Some(GatewayKernelVia::Hosted),
                    status: Some(GatewayKernelStatus::Online),
                },
                KernelAccessCoveredKernel {
                    kernel_id: "k-paired".into(),
                    name: "b3".into(),
                    reason: "paired kernel covered by owner's agent reach (no new approval needed)"
                        .into(),
                    via: Some(GatewayKernelVia::SelfHosted),
                    status: Some(GatewayKernelStatus::Offline),
                },
            ],
        },
    };
    let wire = serde_json::to_value(&granted).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({
            "KernelAccessStatus": {
                "status": {
                    "state": "granted",
                    "holder_pid": 42,
                    "holder_executable": "/usr/bin/codex",
                    "holder_harness": "codex",
                    "kernels": [
                        {
                            "kernel_id": "k-local",
                            "name": "mac",
                            "reason": "local kernel covered by owner's agent reach",
                            "status": "online"
                        },
                        {
                            "kernel_id": "k-rent",
                            "name": "gpu-box",
                            "reason": "owner's kernel covered by owner's agent reach (no new approval needed)",
                            "via": "hosted",
                            "status": "online"
                        },
                        {
                            "kernel_id": "k-paired",
                            "name": "b3",
                            "reason": "paired kernel covered by owner's agent reach (no new approval needed)",
                            "via": "self_hosted",
                            "status": "offline"
                        }
                    ]
                }
            }
        })
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(wire).unwrap(),
        granted
    );
    // Uncovered callers omit `kernels` completely.
    let uncovered = LocalDaemonResponse::KernelAccessStatus {
        status: KernelAccessStatus {
            state: KernelAccessHolderState::NotRequested,
            holder_pid: 42,
            holder_executable: "/usr/bin/codex".into(),
            holder_harness: None,
            grant: None,
            follows: None,
            reason: None,
            kernels: Vec::new(),
        },
    };
    let uncovered_wire = serde_json::to_value(&uncovered).unwrap();
    assert!(
        uncovered_wire["KernelAccessStatus"]["status"]
            .get("kernels")
            .is_none(),
        "{uncovered_wire}"
    );
}

/// An App install waiting for its owner is a prompt of the passkey feed that never expires and carries the App's review.
#[test]
fn app_install_prompt_shape_is_pinned() {
    let prompt = PasskeyPrompt {
        kind: PasskeyPromptKind::AppInstall,
        sudo_request: None,
        requester: None,
        session_id: "session-1".into(),
        session_alias: None,
        interaction_id: "app_install_1".into(),
        title: "Install App".into(),
        message: "Install this App with the declared capabilities?".into(),
        approve_choice_id: "approve".into(),
        refuse_choice_id: "decline".into(),
        requested_at_ms: 1_000,
        expires_at_ms: crate::local::NEVER_EXPIRES_MS,
        app_install: Some(crate::local::AppInstallPresentation {
            request_id: "install-1".into(),
            operation: crate::local::AppInstallPromptOperation::Update,
            review: serde_json::json!({"appId": "dev.acme.notes", "version": "1.2.0", "capabilities": {}}),
        }),
        term: None,
        lifetime_minutes: None,
        max_lifetime_minutes: None,
    };
    assert_eq!(
        serde_json::to_value(&prompt).unwrap(),
        serde_json::json!({
            "kind": "app_install",
            "session_id": "session-1",
            "interaction_id": "app_install_1",
            "title": "Install App",
            "message": "Install this App with the declared capabilities?",
            "approve_choice_id": "approve",
            "refuse_choice_id": "decline",
            "requested_at_ms": 1_000,
            "expires_at_ms": 9_007_199_254_740_991u64,
            "app_install": {
                "request_id": "install-1",
                "operation": "update",
                "review": {"appId": "dev.acme.notes", "version": "1.2.0", "capabilities": {}},
            },
        })
    );
}

#[test]
fn owner_interactions_protocol_1023_list_the_persons_cards_with_why_the_person_keeps_one() {
    use crate::local::{ListOwnerInteractionsRequest, OwnerInteraction, OwnerInteractionChoice};
    let request = LocalDaemonRequest::ListOwnerInteractions(ListOwnerInteractionsRequest {});
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        serde_json::json!({"ListOwnerInteractions": {}})
    );
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"ListOwnerInteractions": {"session_id": "s"}})
    )
    .is_err());
    let card = |session_id: Option<&str>, person_only: Option<&str>| OwnerInteraction {
        session_id: session_id.map(str::to_owned),
        interaction_id: "i".into(),
        title: Some("Install App".into()),
        message: "Install this App?".into(),
        choices: vec![OwnerInteractionChoice {
            id: "approve".into(),
            label: "Install".into(),
            description: Some("Install this App on this kernel.".into()),
        }],
        reply_choice_id: None,
        reply_choice_description: None,
        person_only: person_only.map(str::to_owned),
    };
    let response = LocalDaemonResponse::OwnerInteractionsListed {
        interactions: vec![
            card(Some("s"), None),
            card(Some("s"), Some("it approves a payment")),
            // A card outside any Room carries no session.
            card(None, None),
        ],
    };
    assert_eq!(
        serde_json::to_value(&response).unwrap(),
        serde_json::json!({"OwnerInteractionsListed": {"interactions": [
            {"session_id": "s", "interaction_id": "i", "title": "Install App", "message": "Install this App?",
             "choices": [{"id": "approve", "label": "Install", "description": "Install this App on this kernel."}]},
            {"session_id": "s", "interaction_id": "i", "title": "Install App", "message": "Install this App?",
             "choices": [{"id": "approve", "label": "Install", "description": "Install this App on this kernel."}], "person_only": "it approves a payment"},
            {"interaction_id": "i", "title": "Install App", "message": "Install this App?",
             "choices": [{"id": "approve", "label": "Install", "description": "Install this App on this kernel."}]},
        ]}})
    );
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(serde_json::to_value(&response).unwrap())
            .unwrap(),
        response
    );
}

#[test]
fn durable_kernel_access_reattach_protocol_1040_shape() {
    use crate::local::{
        DurableKernelAccessIdentity, KernelAccessGrant, KernelAccessTerm,
        RequestKernelAccessRequest,
    };
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let durable_req = LocalDaemonRequest::RequestKernelAccess(RequestKernelAccessRequest {
        reason: Some("Coordinator runner".into()),
        holder_pid: None,
        term: Some(KernelAccessTerm::UntilHolderExits),
        no_wait: true,
        durable: true,
        reattach_only: false,
    });
    let reattach_req = LocalDaemonRequest::RequestKernelAccess(RequestKernelAccessRequest {
        reason: None,
        holder_pid: Some(42),
        term: Some(KernelAccessTerm::UntilHolderExits),
        no_wait: true,
        durable: true,
        reattach_only: true,
    });
    let identity = DurableKernelAccessIdentity {
        identity_id: "durable-0123456789abcdef".into(),
        owner_user_id: "local".into(),
        holder_executable: "/usr/local/bin/coord-runner".into(),
        holder_harness: None,
        approved_at_ms: 1_700_000_000_000,
    };
    let grant = KernelAccessGrant {
        grant_id: "access-0123456789abcdef".into(),
        owner_user_id: "local".into(),
        holder_pid: 42,
        holder_executable: "/usr/local/bin/coord-runner".into(),
        holder_harness: None,
        term: KernelAccessTerm::UntilHolderExits,
        expires_at_ms: None,
        covered: Vec::new(),
        covered_jobs: Vec::new(),
        durable_identity_id: Some(identity.identity_id.clone()),
    };
    let listed = LocalDaemonResponse::KernelAccessGrantsListed {
        grants: vec![grant],
        sudo_turns: Vec::new(),
        durable_identities: vec![identity],
    };
    for req in [&durable_req, &reattach_req] {
        let value = serde_json::to_value(req).unwrap();
        assert_eq!(
            serde_json::from_value::<LocalDaemonRequest>(value).unwrap(),
            *req
        );
    }
    let listed_value = serde_json::to_value(&listed).unwrap();
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(listed_value.clone()).unwrap(),
        listed
    );
    assert_eq!(
        listed_value["KernelAccessGrantsListed"]["grants"][0]["durable_identity_id"],
        "durable-0123456789abcdef"
    );
    assert_eq!(
        listed_value["KernelAccessGrantsListed"]["durable_identities"][0]["identity_id"],
        "durable-0123456789abcdef"
    );
}

#[test]
fn scheduled_job_cover_protocol_1041_shapes_are_versioned() {
    use crate::local::{
        CoverKernelAccessJobRequest, CoveredJob, CoveredJobSummary, KernelAccessGrant,
        KernelAccessTerm,
    };
    assert_eq!(
        LOCAL_DAEMON_PROTOCOL_VERSION,
        crate::test_support::expected_local_protocol_version()
    );
    let request = LocalDaemonRequest::CoverKernelAccessJob(CoverKernelAccessJobRequest {
        name: "release-idle-boats".into(),
    });
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        serde_json::json!({"CoverKernelAccessJob": {"name": "release-idle-boats"}})
    );
    assert!(serde_json::from_value::<LocalDaemonRequest>(
        serde_json::json!({"CoverKernelAccessJob": {"name": "a", "extra": true}})
    )
    .is_err());
    let response = LocalDaemonResponse::KernelAccessJobCovered {
        grant_id: "access-1".into(),
        job: CoveredJob {
            job_id: "job-01".into(),
            name: "release-idle-boats".into(),
            file: "/state/private/access-jobs/job-01.access".into(),
        },
    };
    assert_eq!(
        serde_json::from_value::<LocalDaemonResponse>(serde_json::to_value(&response).unwrap())
            .unwrap(),
        response
    );
    let grant = KernelAccessGrant {
        grant_id: "access-1".into(),
        owner_user_id: "local".into(),
        holder_pid: 42,
        holder_executable: "/usr/bin/agent".into(),
        holder_harness: Some("claude".into()),
        term: KernelAccessTerm::UntilHolderExits,
        expires_at_ms: None,
        covered: Vec::new(),
        covered_jobs: vec![CoveredJobSummary {
            job_id: "job-01".into(),
            name: "release-idle-boats".into(),
        }],
        durable_identity_id: None,
    };
    let wire_grant = serde_json::to_value(&grant).unwrap();
    assert_eq!(
        wire_grant["covered_jobs"],
        serde_json::json!([{"job_id": "job-01", "name": "release-idle-boats"}])
    );
    // Listed grant metadata carries no secret or file path.
    assert!(wire_grant["covered_jobs"][0].get("file").is_none());
    assert!(wire_grant["covered_jobs"][0].get("token").is_none());
}
