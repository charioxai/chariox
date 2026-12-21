use std::time::Duration;

use base64::Engine as _;

use super::bridge::CallAudioUse;
use super::modem::ModemBackend;
use super::remote_audio::{
    decode_remote_uplink_pcm, RemoteAudioEvent, MAX_REMOTE_AUDIO_FRAME_BYTES,
};
use super::{AgentBinding, CallService};
use crate::local::{CallActor, CallAudioOwner, CallHandler, CallState};
use crate::test_support::TestTempDir;

fn actor(name: &str) -> CallActor {
    CallActor::Person {
        client: name.to_string(),
    }
}

#[tokio::test]
async fn r1052_k1_remote_answer_keeps_handset_mic_cut_and_streams_both_ways() {
    let dir = TestTempDir::new("r1052-remote-answer");
    let calls = CallService::with_test_modem(dir.path().to_path_buf());
    let (modem, bridge) = calls.test_parts();
    calls.watch_modem().await;
    let modem_call = modem.simulate_incoming_call("0", "+491701112233").unwrap();
    let changed = calls.reconcile(600).await.unwrap();
    let call_id = changed[0].call_id.clone();

    let answered = calls
        .answer_for_remote(&call_id, actor("laptop-1"))
        .await
        .unwrap();
    assert_eq!(answered.state, CallState::Active);
    assert_eq!(answered.handler, CallHandler::Person);
    let stream_id = match answered.audio_owner {
        Some(CallAudioOwner::Remote { stream_id }) => stream_id,
        other => panic!("expected Remote audio owner, got {other:?}"),
    };
    assert_eq!(
        bridge.audio_use(&modem_call.id),
        Some(CallAudioUse::KernelVoice),
        "remote answer must keep the phone handset microphone cut"
    );

    // Downlink: caller PCM pushed into bridge RX arrives on remote subscription.
    let (_info, mut rx) = calls.subscribe_remote_audio(&call_id, &stream_id).unwrap();
    let caller_pcm = [0x34u8, 0x12u8].repeat(320);
    bridge.push_rx_audio(&modem_call.id, &caller_pcm).unwrap();
    let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out waiting for downlink frame")
        .unwrap();
    match event {
        RemoteAudioEvent::Frame {
            seq,
            sample_rate_hz,
            channels,
            pcm_base64,
        } => {
            assert_eq!(seq, 1);
            assert_eq!(sample_rate_hz, 16_000);
            assert_eq!(channels, 1);
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(&pcm_base64)
                .unwrap();
            assert_eq!(decoded, caller_pcm);
        }
        other => panic!("expected Frame, got {other:?}"),
    }

    // Uplink: laptop PCM pushed via push_remote_audio lands in bridge TX.
    let laptop_pcm = [0x78u8, 0x56u8].repeat(160);
    let laptop_b64 = base64::engine::general_purpose::STANDARD.encode(&laptop_pcm);
    calls
        .push_remote_audio(&call_id, &stream_id, 16_000, &laptop_b64)
        .unwrap();
    assert_eq!(bridge.take_tx_audio(&modem_call.id), laptop_pcm);

    // Mute drops uplink PCM silently while keeping downlink alive.
    let muted = calls.set_audio_route(&call_id, true, false).await.unwrap();
    assert!(muted.audio.muted);
    calls
        .push_remote_audio(&call_id, &stream_id, 16_000, &laptop_b64)
        .unwrap();
    assert!(
        bridge.take_tx_audio(&modem_call.id).is_empty(),
        "muted remote client must not write uplink audio"
    );

    // Exclusivity: a second client cannot attach while stream_id is active.
    let err = calls.attach_remote_audio(&call_id).await.unwrap_err();
    assert!(
        err.to_string().contains("already holds"),
        "expected already attached error, got {err}"
    );

    // Hand back to phone handset restores CallAudioUse::Person and notifies Ended.
    let handed = calls
        .detach_remote_audio(&call_id, &stream_id, true)
        .await
        .unwrap();
    assert_eq!(handed.audio_owner, Some(CallAudioOwner::Phone));
    assert_eq!(bridge.audio_use(&modem_call.id), Some(CallAudioUse::Person));

    let ended = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Ok(RemoteAudioEvent::Ended { reason }) => return reason,
                Ok(RemoteAudioEvent::Frame { .. }) => continue,
                Err(_) => return "closed".to_string(),
            }
        }
    })
    .await
    .expect("timed out waiting for Ended");
    assert_eq!(ended, "handed_to_phone");
}

#[tokio::test]
async fn r1052_k2_remote_take_over_stops_agent_and_keeps_handset_mic_cut() {
    let dir = TestTempDir::new("r1052-remote-takeover");
    let calls = CallService::with_test_modem(dir.path().to_path_buf());
    let (modem, bridge) = calls.test_parts();
    calls.watch_modem().await;
    let modem_call = modem.simulate_incoming_call("0", "+491704445566").unwrap();
    let changed = calls.reconcile(600).await.unwrap();
    let call_id = changed[0].call_id.clone();

    let binding = AgentBinding {
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
        instruction: "Screen the call.".into(),
        opening: None,
        context: Default::default(),
        system_prompt_additions: None,
    };
    let (agent_call, conversation) = calls
        .answer_by_agent(&call_id, binding, actor("phone"))
        .await
        .unwrap();
    assert_eq!(agent_call.audio_owner, Some(CallAudioOwner::Agent));

    let taken = calls
        .take_over_for_remote(&call_id, actor("laptop-2"))
        .await
        .unwrap();
    assert_eq!(taken.handler, CallHandler::Person);
    let stream_id = match taken.audio_owner {
        Some(CallAudioOwner::Remote { stream_id }) => stream_id,
        other => panic!("expected Remote audio owner after remote take over, got {other:?}"),
    };
    assert!(conversation.ended().is_some(), "agent conversation stopped");
    assert_eq!(
        bridge.audio_use(&modem_call.id),
        Some(CallAudioUse::KernelVoice),
        "handset microphone must remain cut after remote take over"
    );

    // Hangup stops the remote stream cleanly and releases the bridge.
    let (_info, mut rx) = calls.subscribe_remote_audio(&call_id, &stream_id).unwrap();
    calls.hangup(&call_id, actor("laptop-2")).await.unwrap();
    assert!(!bridge.is_bridged(&modem_call.id));
    let reason = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match rx.recv().await {
                Ok(RemoteAudioEvent::Ended { reason }) => return reason,
                Ok(RemoteAudioEvent::Frame { .. }) => continue,
                Err(_) => return "closed".to_string(),
            }
        }
    })
    .await
    .expect("hangup must notify remote audio ended");
    assert_eq!(reason, "call_ended");
}

#[test]
fn r1052_k4_uplink_pcm_validation_and_8khz_resampling() {
    // Reject unsupported sample rate
    let valid_b64 = base64::engine::general_purpose::STANDARD.encode([0u8, 1, 2, 3]);
    assert!(decode_remote_uplink_pcm(&valid_b64, 44_100, 16_000).is_err());

    // Reject odd byte length
    let odd_b64 = base64::engine::general_purpose::STANDARD.encode([0u8, 1, 2]);
    assert!(decode_remote_uplink_pcm(&odd_b64, 16_000, 16_000).is_err());

    // Reject oversized frame (> MAX_REMOTE_AUDIO_FRAME_BYTES)
    let big = vec![0u8; MAX_REMOTE_AUDIO_FRAME_BYTES + 2];
    let big_b64 = base64::engine::general_purpose::STANDARD.encode(&big);
    assert!(decode_remote_uplink_pcm(&big_b64, 16_000, 16_000).is_err());

    // 8 kHz -> 16 kHz resamples cleanly to 2x length
    let pcm_8k = vec![0u8; 640]; // 40 ms @ 8 kHz
    let b64_8k = base64::engine::general_purpose::STANDARD.encode(&pcm_8k);
    let pcm_16k = decode_remote_uplink_pcm(&b64_8k, 8_000, 16_000).unwrap();
    assert_eq!(pcm_16k.len(), 1_280);
}

#[tokio::test]
async fn attach_remote_audio_to_reconciled_shell_call_fails_without_deadlocking() {
    let dir = TestTempDir::new("r1052-shell-call-attach");
    let calls = CallService::with_test_modem(dir.path().to_path_buf());
    let (modem, _bridge) = calls.test_parts();
    calls.watch_modem().await;
    // Simulate a call answered directly in the phone shell before Chariox reconciles it:
    // reconcile tracks it as an Active Person call with no active_calls bridge handle.
    let modem_call = modem.simulate_incoming_call("0", "+491709998877").unwrap();
    modem.accept_call("0", &modem_call.id).await.unwrap();
    let changed = calls.reconcile(600).await.unwrap();
    let call_id = changed[0].call_id.clone();

    let err = tokio::time::timeout(Duration::from_secs(2), calls.attach_remote_audio(&call_id))
        .await
        .expect("attach_remote_audio must not deadlock when no bridge handle exists")
        .expect_err("attaching without a call audio bridge must return an error");
    assert!(
        err.to_string().contains("no call audio bridge"),
        "unexpected error: {err}"
    );

    // Subsequent call operations must still acquire the lock cleanly without blocking.
    let calls_ref = std::sync::Arc::clone(&calls);
    let call_id_ref = call_id.clone();
    let open = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::task::spawn_blocking(move || calls_ref.open_call(&call_id_ref)),
    )
    .await
    .expect("open_call after failed attach must not block")
    .unwrap();
    assert_eq!(open.map(|call| call.call_id), Some(call_id));
}

#[tokio::test]
async fn r1175_failed_remote_open_restores_handset_and_allows_retry() {
    use super::bridge::{BridgeHandle, LoopbackCallBridge};
    use super::modem::MockModemBackend;
    use super::remote_audio::{LoopbackRemoteAudioFactory, RemoteAudioFactory, RemoteAudioPair};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    struct FailFirstOpen {
        bridge: Arc<LoopbackCallBridge>,
        failed: AtomicBool,
    }

    impl RemoteAudioFactory for FailFirstOpen {
        fn open(
            &self,
            handle: &BridgeHandle,
            stopped: Arc<AtomicBool>,
        ) -> Result<RemoteAudioPair, crate::error::DaemonError> {
            assert_eq!(
                self.bridge.audio_use(&handle.call_id),
                Some(CallAudioUse::KernelVoice)
            );
            if !self.failed.swap(true, Ordering::SeqCst) {
                return Err(super::refuse(
                    "call_audio_stream_failed",
                    "simulated open failure",
                    true,
                ));
            }
            LoopbackRemoteAudioFactory::new(self.bridge.clone()).open(handle, stopped)
        }
    }

    let dir = TestTempDir::new("remote-open-recovery");
    let modem = Arc::new(MockModemBackend::new());
    let bridge = Arc::new(LoopbackCallBridge::new());
    let mut service = CallService::build(dir.path().to_path_buf(), modem.clone(), bridge.clone());
    service.remote_audio_factory = Arc::new(FailFirstOpen {
        bridge: bridge.clone(),
        failed: AtomicBool::new(false),
    });
    let calls = service.into_arc();
    calls.watch_modem().await;
    let incoming = modem.simulate_incoming_call("0", "").unwrap();
    let id = calls.reconcile(600).await.unwrap()[0].call_id.clone();
    calls.answer(&id, actor("phone")).await.unwrap();
    calls.set_audio_route(&id, false, true).await.unwrap();

    let error = calls.attach_remote_audio(&id).await.unwrap_err();
    assert!(
        error.to_string().contains("simulated open failure"),
        "{error}"
    );
    assert_eq!(bridge.audio_use(&incoming.id), Some(CallAudioUse::Person));
    assert_eq!(bridge.audio_route(&incoming.id), Some((false, true)));
    let active = calls.open_call(&id).unwrap();
    assert_eq!(active.state, CallState::Active);
    assert_eq!(active.audio_owner, Some(CallAudioOwner::Phone));

    let (stream, _) = calls.attach_remote_audio(&id).await.unwrap();
    calls
        .detach_remote_audio(&id, &stream.stream_id, true)
        .await
        .unwrap();
    calls.hangup(&id, actor("phone")).await.unwrap();
}

#[tokio::test]
async fn r1175_second_attachment_leaves_live_remote_audio_untouched() {
    let dir = TestTempDir::new("remote-audio-exclusive");
    let calls = CallService::with_test_modem(dir.path().to_path_buf());
    let (modem, bridge) = calls.test_parts();
    calls.watch_modem().await;
    let incoming = modem.simulate_incoming_call("0", "").unwrap();
    let id = calls.reconcile(600).await.unwrap()[0].call_id.clone();
    calls.answer(&id, actor("phone")).await.unwrap();
    let (stream, first) = calls.attach_remote_audio(&id).await.unwrap();
    let (_, mut rx) = calls
        .subscribe_remote_audio(&id, &stream.stream_id)
        .unwrap();

    let error = calls.attach_remote_audio(&id).await.unwrap_err();
    assert!(error.to_string().contains("already holds"), "{error}");
    assert_eq!(bridge.handoffs(), vec![CallAudioUse::KernelVoice]);
    assert_eq!(calls.open_call(&id).unwrap().audio_owner, first.audio_owner);

    let pcm = [1u8, 2].repeat(640);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&pcm);
    calls
        .push_remote_audio(&id, &stream.stream_id, 16_000, &encoded)
        .unwrap();
    assert_eq!(bridge.take_tx_audio(&incoming.id), pcm);
    bridge.push_rx_audio(&incoming.id, &pcm).unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(frame, RemoteAudioEvent::Frame { pcm_base64, .. } if pcm_base64 == encoded));
    calls.hangup(&id, actor("phone")).await.unwrap();
}

#[tokio::test]
async fn row_1406_remote_audio_speaker_toggle_switches_phone_bridge_output() {
    let dir = TestTempDir::new("r1406-remote-speaker");
    let calls = CallService::with_test_modem(dir.path().to_path_buf());
    let (modem, bridge) = calls.test_parts();
    calls.watch_modem().await;
    let incoming = modem.simulate_incoming_call("0", "").unwrap();
    let call_id = calls.reconcile(600).await.unwrap()[0].call_id.clone();
    calls.answer(&call_id, actor("phone")).await.unwrap();
    let (stream, _) = calls.attach_remote_audio(&call_id).await.unwrap();
    assert_eq!(
        bridge.audio_use(&incoming.id),
        Some(CallAudioUse::KernelVoice)
    );

    // Toggling speaker from a remote banner (e.g. Mac) must route through the phone bridge so
    // the phone's physical loudspeaker/earpiece switches, while remote audio stays attached.
    let on_speaker = calls.set_audio_route(&call_id, false, true).await.unwrap();
    assert_eq!(
        on_speaker.audio,
        crate::local::CallAudioRoute {
            muted: false,
            speaker: true,
        }
    );
    assert_eq!(bridge.audio_route(&incoming.id), Some((false, true)));
    assert_eq!(
        bridge.audio_use(&incoming.id),
        Some(CallAudioUse::KernelVoice)
    );

    // Muting while keeping speaker unchanged drops remote uplink AND keeps the bridge's recorded
    // route synchronized so handing back to the phone never hot-mics (row 1406 P2).
    let muted = calls.set_audio_route(&call_id, true, true).await.unwrap();
    assert_eq!(
        muted.audio,
        crate::local::CallAudioRoute {
            muted: true,
            speaker: true,
        }
    );
    assert_eq!(bridge.audio_route(&incoming.id), Some((true, true)));
    let laptop_pcm = [0x12u8, 0x34].repeat(160);
    let laptop_b64 = base64::engine::general_purpose::STANDARD.encode(&laptop_pcm);
    calls
        .push_remote_audio(&call_id, &stream.stream_id, 16_000, &laptop_b64)
        .unwrap();
    assert!(bridge.take_tx_audio(&incoming.id).is_empty());

    calls.hangup(&call_id, actor("phone")).await.unwrap();
}

#[tokio::test]
async fn remote_take_over_while_ringing_out_attaches_remote_audio_and_skips_agent_voice_on_answer()
{
    let dir = TestTempDir::new("remote-takeover-ringing-out");
    let calls = CallService::with_test_modem(dir.path().to_path_buf());
    let (modem, bridge) = calls.test_parts();
    calls.watch_modem().await;
    let binding = AgentBinding {
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
        instruction: "Book a table.".into(),
        opening: None,
        context: Default::default(),
        system_prompt_additions: None,
    };
    let super::PlaceOutcome::Placed(placed) = calls
        .place_for_agent("+491704445566", binding, actor("laptop-2"))
        .await
        .unwrap()
    else {
        panic!("expected placed outgoing call");
    };
    let dialled = modem.list_calls("0").await.unwrap().remove(0);
    modem
        .set_call_state("0", &dialled.id, super::modem::ModemCallState::RingingOut)
        .unwrap();
    let changed = calls.reconcile(600).await.unwrap();
    assert_eq!(changed[0].state, CallState::RingingOut);
    let conversation = calls.conversation(&placed.call_id).unwrap();

    let taken = calls
        .take_over_for_remote(&placed.call_id, actor("laptop-2"))
        .await
        .unwrap();
    assert_eq!(taken.state, CallState::RingingOut);
    assert_eq!(taken.handler, CallHandler::Person);
    let stream_id = match taken.audio_owner {
        Some(CallAudioOwner::Remote { stream_id }) => stream_id,
        other => panic!("expected Remote audio owner after remote take over, got {other:?}"),
    };
    assert!(conversation.ended().is_some());
    assert_eq!(
        bridge.audio_use(&dialled.id),
        Some(CallAudioUse::KernelVoice),
        "handset mic must stay cut after remote take over while ringing out"
    );

    modem.remote_answer("0", &dialled.id).unwrap();
    let answered = calls.reconcile(600).await.unwrap();
    assert_eq!(answered[0].state, CallState::Active);
    assert_eq!(answered[0].handler, CallHandler::Person);
    assert!(!answered[0].audit.disclosure_played);
    assert!(calls
        .subscribe_remote_audio(&placed.call_id, &stream_id)
        .is_ok());

    calls
        .hangup(&placed.call_id, actor("laptop-2"))
        .await
        .unwrap();
}
