//! Focused unit tests for direct Qualcomm QMI VOICE incoming-call rejection (Row 1289).

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::bridge::LoopbackCallBridge;
use super::modem::MmcliModemBackend;
use super::qmi_voice::{
    QmiTransportError, QmiVoiceEndpoint, QmiVoiceTransport, QMI_VOICE_CALL_TYPE_VOIP,
    QMI_VOICE_MSG_END_CALL, QMI_VOICE_MSG_GET_ALL_CALL_INFO, QMI_VOICE_MSG_MANAGE_CALLS,
};
use super::CallService;
use crate::local::{CallActor, CallEndReason, CallState};
use crate::test_support::TestTempDir;

const EP_MODEM0: QmiVoiceEndpoint = QmiVoiceEndpoint { node: 0, port: 10 };
const EP_MODEM2: QmiVoiceEndpoint = QmiVoiceEndpoint { node: 2, port: 20 };

#[derive(Clone)]
struct SimCall {
    id: u8,
    state: u8,
    call_type: u8,
    direction: u8,
    number: &'static str,
}

impl SimCall {
    fn cs_incoming(id: u8, number: &'static str) -> Self {
        Self {
            id,
            state: 0x02,     // INCOMING
            call_type: 0x00, // VOICE (CS)
            direction: 0x02, // MT
            number,
        }
    }

    fn voip_incoming(id: u8, number: &'static str) -> Self {
        Self {
            id,
            state: 0x02,
            call_type: QMI_VOICE_CALL_TYPE_VOIP,
            direction: 0x02,
            number,
        }
    }

    fn cs_held(id: u8, number: &'static str) -> Self {
        Self {
            id,
            state: 0x06,     // HOLD
            call_type: 0x00, // VOICE (CS)
            direction: 0x01, // MO
            number,
        }
    }
}

struct ServerState {
    calls: Vec<SimCall>,
    sent: Vec<Vec<u8>>,
    stick_incoming: bool,
    get_info_qmi_error: Option<u16>,
    /// Optional per-call-count error for GET_ALL_CALL_INFO (1-based query index).
    fail_get_info_after: Option<usize>,
    get_info_queries: usize,
    manage_calls_qmi_error: Option<u16>,
    end_call_qmi_error: Option<u16>,
    /// Optional hook mutating the server's call table right after a MANAGE_CALLS response.
    on_manage_calls: Option<Box<dyn Fn(&mut Vec<SimCall>, usize) + Send>>,
    manage_calls_seen: usize,
}

impl ServerState {
    fn new(calls: Vec<SimCall>) -> Self {
        Self {
            calls,
            sent: Vec::new(),
            stick_incoming: false,
            get_info_qmi_error: None,
            fail_get_info_after: None,
            get_info_queries: 0,
            manage_calls_qmi_error: None,
            end_call_qmi_error: None,
            on_manage_calls: None,
            manage_calls_seen: 0,
        }
    }
}

struct FakeQmiVoice {
    endpoints: Vec<QmiVoiceEndpoint>,
    servers: Mutex<BTreeMap<(u32, u32), ServerState>>,
}

impl FakeQmiVoice {
    fn single(calls: Vec<SimCall>) -> Arc<Self> {
        let mut servers = BTreeMap::new();
        servers.insert((EP_MODEM0.node, EP_MODEM0.port), ServerState::new(calls));
        Arc::new(Self {
            endpoints: vec![EP_MODEM0],
            servers: Mutex::new(servers),
        })
    }

    fn multi(entries: Vec<(QmiVoiceEndpoint, Vec<SimCall>)>) -> Arc<Self> {
        let mut endpoints = Vec::with_capacity(entries.len());
        let mut servers = BTreeMap::new();
        for (ep, calls) in entries {
            endpoints.push(ep);
            servers.insert((ep.node, ep.port), ServerState::new(calls));
        }
        Arc::new(Self {
            endpoints,
            servers: Mutex::new(servers),
        })
    }

    fn with_server_mut<R>(&self, ep: QmiVoiceEndpoint, f: impl FnOnce(&mut ServerState) -> R) -> R {
        let mut map = self.servers.lock().unwrap();
        let state = map.get_mut(&(ep.node, ep.port)).unwrap();
        f(state)
    }

    fn sent_packets(&self, ep: QmiVoiceEndpoint, msg_id: u16) -> Vec<Vec<u8>> {
        let map = self.servers.lock().unwrap();
        map.get(&(ep.node, ep.port))
            .unwrap()
            .sent
            .iter()
            .filter(|pkt| pkt.len() >= 5 && u16::from_le_bytes([pkt[3], pkt[4]]) == msg_id)
            .cloned()
            .collect()
    }

    fn total_sent(&self, ep: QmiVoiceEndpoint) -> usize {
        self.servers
            .lock()
            .unwrap()
            .get(&(ep.node, ep.port))
            .unwrap()
            .sent
            .len()
    }

    fn build_response(txn_id: u16, msg_id: u16, tlvs: &[(u8, &[u8])]) -> Vec<u8> {
        let tlv_len: usize = tlvs.iter().map(|(_, v)| 3 + v.len()).sum();
        let mut out = Vec::with_capacity(7 + tlv_len);
        out.push(0x02); // QMI service response
        out.extend_from_slice(&txn_id.to_le_bytes());
        out.extend_from_slice(&msg_id.to_le_bytes());
        out.extend_from_slice(&(tlv_len as u16).to_le_bytes());
        for (tag, val) in tlvs {
            out.push(*tag);
            out.extend_from_slice(&(val.len() as u16).to_le_bytes());
            out.extend_from_slice(val);
        }
        out
    }

    fn error_tlv(err_code: u16) -> [u8; 4] {
        let [lo, hi] = err_code.to_le_bytes();
        [0x01, 0x00, lo, hi]
    }
}

impl QmiVoiceTransport for FakeQmiVoice {
    fn discover_endpoints(
        &self,
        _deadline: Instant,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
        Ok(self.endpoints.clone())
    }

    fn exchange_on(
        &self,
        endpoint: QmiVoiceEndpoint,
        request: &[u8],
        _timeout: Duration,
    ) -> Result<Vec<u8>, QmiTransportError> {
        let mut map = self.servers.lock().unwrap();
        let Some(server) = map.get_mut(&(endpoint.node, endpoint.port)) else {
            return Err(QmiTransportError::Io(format!(
                "unknown endpoint {endpoint:?}"
            )));
        };
        server.sent.push(request.to_vec());
        let txn_id = u16::from_le_bytes([request[1], request[2]]);
        let msg_id = u16::from_le_bytes([request[3], request[4]]);
        let ok_tlv = [0u8, 0, 0, 0];

        match msg_id {
            QMI_VOICE_MSG_GET_ALL_CALL_INFO => {
                server.get_info_queries += 1;
                if let Some(err_code) = server.get_info_qmi_error {
                    let err_tlv = Self::error_tlv(err_code);
                    return Ok(Self::build_response(txn_id, msg_id, &[(0x02, &err_tlv)]));
                }
                if let Some(after) = server.fail_get_info_after {
                    if server.get_info_queries > after {
                        let err_tlv = Self::error_tlv(0x0003);
                        return Ok(Self::build_response(txn_id, msg_id, &[(0x02, &err_tlv)]));
                    }
                }
                let mut info = vec![server.calls.len() as u8];
                let mut nums = vec![server.calls.len() as u8];
                for c in &server.calls {
                    info.extend_from_slice(&[
                        c.id,
                        c.state,
                        c.call_type,
                        c.direction,
                        0x04,
                        0x00,
                        0x00,
                    ]);
                    nums.push(c.id);
                    nums.push(0x00);
                    nums.push(c.number.len() as u8);
                    nums.extend_from_slice(c.number.as_bytes());
                }
                Ok(Self::build_response(
                    txn_id,
                    msg_id,
                    &[(0x02, &ok_tlv), (0x10, &info), (0x11, &nums)],
                ))
            }
            QMI_VOICE_MSG_MANAGE_CALLS => {
                server.manage_calls_seen += 1;
                if let Some(err_code) = server.manage_calls_qmi_error {
                    let err_tlv = Self::error_tlv(err_code);
                    return Ok(Self::build_response(txn_id, msg_id, &[(0x02, &err_tlv)]));
                }
                let mut sups = None;
                let mut call_id = None;
                let mut cursor = 7;
                while cursor + 3 <= request.len() {
                    let tag = request[cursor];
                    let len =
                        u16::from_le_bytes([request[cursor + 1], request[cursor + 2]]) as usize;
                    cursor += 3;
                    if tag == 0x01 && len == 1 {
                        sups = Some(request[cursor]);
                    } else if tag == 0x10 && len == 1 {
                        call_id = Some(request[cursor]);
                    }
                    cursor += len;
                }
                // Model real Qualcomm QMI IDL semantics accurately:
                // - sups 0x01 (RELEASE_HELD_OR_WAITING / UDUB) acts globally on ALL held and
                //   incoming/waiting CS calls (ignoring call_id).
                // - sups 0x09 (RELEASE_SPECIFIED_CALL) acts ONLY on `call_id`.
                match sups {
                    Some(0x01) => {
                        for c in &mut server.calls {
                            if c.state == 0x06 {
                                c.state = 0x09; // UDUB releases HELD calls!
                            } else if !server.stick_incoming
                                && matches!(c.state, 0x02 | 0x07 | 0x0A | 0x0B)
                                && c.call_type != QMI_VOICE_CALL_TYPE_VOIP
                            {
                                c.state = 0x09;
                            }
                        }
                    }
                    Some(0x09) => {
                        if !server.stick_incoming {
                            if let Some(cid) = call_id {
                                for c in &mut server.calls {
                                    if c.id == cid {
                                        c.state = 0x09;
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
                let seen = server.manage_calls_seen;
                if let Some(hook) = server.on_manage_calls.take() {
                    hook(&mut server.calls, seen);
                    server.on_manage_calls = Some(hook);
                }
                Ok(Self::build_response(txn_id, msg_id, &[(0x02, &ok_tlv)]))
            }
            QMI_VOICE_MSG_END_CALL => {
                if let Some(err_code) = server.end_call_qmi_error {
                    let err_tlv = Self::error_tlv(err_code);
                    return Ok(Self::build_response(txn_id, msg_id, &[(0x02, &err_tlv)]));
                }
                let mut call_id = None;
                let mut cursor = 7;
                while cursor + 3 <= request.len() {
                    let tag = request[cursor];
                    let len =
                        u16::from_le_bytes([request[cursor + 1], request[cursor + 2]]) as usize;
                    cursor += 3;
                    if tag == 0x01 && len == 1 {
                        call_id = Some(request[cursor]);
                    }
                    cursor += len;
                }
                if !server.stick_incoming {
                    if let Some(cid) = call_id {
                        for c in &mut server.calls {
                            if c.id == cid {
                                c.state = 0x09;
                            }
                        }
                    }
                }
                Ok(Self::build_response(txn_id, msg_id, &[(0x02, &ok_tlv)]))
            }
            other => Err(QmiTransportError::Protocol(format!(
                "unexpected msg 0x{other:04x}"
            ))),
        }
    }
}

fn write_fake_mmcli(dir: &Path, ports_json: Option<&str>, hangup_flag: Option<&Path>) -> String {
    let script = dir.join("mmcli");
    let ports_field = match ports_json {
        Some(ports) => format!(r#","ports":{ports}"#),
        None => String::new(),
    };
    let flag_path = hangup_flag
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| dir.join("unused-mm-terminated").display().to_string());
    let body = format!(
        r#"#!/bin/sh
case "$*" in
  "-J -L") echo '{{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}}' ;;
  "-J -m 0") echo '{{"modem":{{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{{"manufacturer":"QUALCOMM","model":"SDM845","state":"registered","own-numbers":["+14155550100"]{ports_field}}},"voice":{{"call":["/org/freedesktop/ModemManager1/Call/7"]}}}}}}' ;;
  "-J -m 0 --voice-list-calls") echo '{{"modem.voice.call":["/org/freedesktop/ModemManager1/Call/7"]}}' ;;
  "-J -m 0 -o 7")
    if [ -f "{flag_path}" ]; then
      echo '{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/7","properties":{{"number":"+14155550199","direction":"incoming","state":"terminated","state-reason":"terminated","multiparty":"no","audio-port":"--"}}}}}}'
    else
      echo '{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/7","properties":{{"number":"+14155550199","direction":"incoming","state":"ringing-in","state-reason":"incoming-new","multiparty":"no","audio-port":"--"}}}}}}'
    fi
    ;;
  "-m 0 -o 7 --hangup")
    touch "{flag_path}"
    exit 0
    ;;
  *) exit 2 ;;
esac
"#
    );
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script.display().to_string()
}

#[cfg(target_os = "linux")]
#[test]
fn row_1289_qrtr_bind_preserves_kernel_local_node() {
    use super::qmi_voice::{local_qrtr_bind_addr, QrtrQmiVoiceTransport, SockAddrQrtr};

    // Linux v6.12 initializes AF_QIPCRTR sockets with sq_node = qrtr_local_nid = 1 and rejects
    // bind(sq_node = 0) with EINVAL. Verify local_qrtr_bind_addr preserves sq_node = 1.
    let from_getsockname = SockAddrQrtr {
        sq_family: QrtrQmiVoiceTransport::AF_QIPCRTR as libc::sa_family_t,
        sq_node: 1,
        sq_port: 0,
    };
    let bind_addr = local_qrtr_bind_addr(from_getsockname);
    assert_eq!(
        bind_addr.sq_family,
        QrtrQmiVoiceTransport::AF_QIPCRTR as u16
    );
    assert_eq!(bind_addr.sq_node, 1);
    assert_eq!(bind_addr.sq_port, 0);
}

#[tokio::test]
async fn row_1289_qmi_decline_sends_idl_udub_or_targeted_end_and_protects_other_lines() {
    // 1. Lone CS incoming call -> VOICE_MANAGE_CALLS (0x0031) with TLV 0x01 = 0x01 (UDUB),
    //    NO TLV 0x10 call_id (per QMI IDL), and TLV 0x11 = VOICE_REJECT_CAUSE_USER_BUSY (1u32 LE).
    let dir1 = TestTempDir::new("calls-qmi-1289-udub");
    let script1 = write_fake_mmcli(dir1.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi1 = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    let svc1 = CallService::with_parts(
        dir1.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script1,
            Duration::from_secs(5),
            qmi1.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc1.watch_modem().await;
    let ringing1 = svc1.reconcile(12 * 60).await.unwrap().remove(0);
    let declined1 = svc1
        .decline(
            &ringing1.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("QMI UDUB rejects lone CS incoming call");
    assert_eq!(
        declined1.state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
    let manage1 = qmi1.sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS);
    assert_eq!(manage1.len(), 1);
    // TLV 0x01 (len 1) = 0x01; TLV 0x11 (len 4) = 0x0000_0001 (USER_BUSY); NO TLV 0x10 call_id!
    assert_eq!(
        &manage1[0][7..],
        &[0x01, 0x01, 0x00, 0x01, 0x11, 0x04, 0x00, 0x01, 0x00, 0x00, 0x00]
    );

    // 2. Another call is HOLD -> must send SUPS_TYPE_RELEASE_SPECIFIED_CALL (0x09) + TLV 0x10 = 4
    //    + TLV 0x11 = USER_BUSY; held call stays HOLD.
    let dir2 = TestTempDir::new("calls-qmi-1289-held");
    let script2 = write_fake_mmcli(dir2.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi2 = FakeQmiVoice::single(vec![
        SimCall::cs_held(1, "+14155550101"),
        SimCall::cs_incoming(4, "+14155550199"),
    ]);
    let svc2 = CallService::with_parts(
        dir2.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script2,
            Duration::from_secs(5),
            qmi2.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc2.watch_modem().await;
    let ringing2 = svc2.reconcile(12 * 60).await.unwrap().remove(0);
    svc2.decline(
        &ringing2.call_id,
        CallActor::Person {
            client: "phone".into(),
        },
    )
    .await
    .expect("RELEASE_SPECIFIED_CALL rejects only incoming line");
    let manage2 = qmi2.sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS);
    assert_eq!(manage2.len(), 1);
    assert_eq!(
        &manage2[0][7..],
        &[
            0x01, 0x01, 0x00, 0x09, 0x10, 0x01, 0x00, 0x04, 0x11, 0x04, 0x00, 0x01, 0x00, 0x00,
            0x00,
        ]
    );
    assert_eq!(
        qmi2.with_server_mut(EP_MODEM0, |s| s
            .calls
            .iter()
            .find(|c| c.id == 1)
            .unwrap()
            .state),
        0x06,
        "held line must stay HOLD"
    );

    // 3. VoIP/VoLTE incoming call (call_type == 0x09) -> sends VOICE_END_CALL (0x0021) with
    //    TLV 0x01 = call_id and TLV 0x10 = VOICE_REJECT_CAUSE_USER_BUSY (1u32 LE), never UDUB 0x01.
    let dir3 = TestTempDir::new("calls-qmi-1289-voip");
    let script3 = write_fake_mmcli(dir3.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi3 = FakeQmiVoice::single(vec![SimCall::voip_incoming(8, "+14155550199")]);
    let svc3 = CallService::with_parts(
        dir3.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script3,
            Duration::from_secs(5),
            qmi3.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc3.watch_modem().await;
    let ringing3 = svc3.reconcile(12 * 60).await.unwrap().remove(0);
    svc3.decline(
        &ringing3.call_id,
        CallActor::Person {
            client: "phone".into(),
        },
    )
    .await
    .expect("VoIP call rejected via VOICE_END_CALL with USER_BUSY cause");
    assert_eq!(
        qmi3.sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS)
            .len(),
        0,
        "VoIP incoming call must not use CS UDUB MANAGE_CALLS"
    );
    let end3 = qmi3.sent_packets(EP_MODEM0, QMI_VOICE_MSG_END_CALL);
    assert_eq!(end3.len(), 1);
    assert_eq!(
        &end3[0][7..],
        &[0x01, 0x01, 0x00, 0x08, 0x10, 0x04, 0x00, 0x01, 0x00, 0x00, 0x00]
    );

    // 4. Target A expired while caller B is sole incoming call -> must never substitute B.
    let dir4 = TestTempDir::new("calls-qmi-1289-mismatch");
    let script4 = write_fake_mmcli(dir4.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi4 = FakeQmiVoice::single(vec![SimCall::cs_incoming(9, "+14155550200")]);
    let svc4 = CallService::with_parts(
        dir4.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script4,
            Duration::from_secs(5),
            qmi4.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc4.watch_modem().await;
    let ringing4 = svc4.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = svc4.take_unpublished();
    let err4 = svc4
        .decline(
            &ringing4.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(err4.to_string().contains("already ended"), "got: {err4}");
    assert_eq!(
        qmi4.sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS)
            .len(),
        0
    );
    assert_eq!(
        qmi4.sent_packets(EP_MODEM0, QMI_VOICE_MSG_END_CALL).len(),
        0
    );
    assert_eq!(qmi4.with_server_mut(EP_MODEM0, |s| s.calls[0].state), 0x02);
    assert!(svc4.take_unpublished().is_empty());
}

#[tokio::test]
async fn row_1289_initial_qmi_error_refuses_synthetic_mm_terminated() {
    // Finding 3: Initial GET_ALL_CALL_INFO returns a QMI error. Must NOT fall back to mmcli
    // --hangup (whose synthetic `terminated` state would falsely record Declined).
    let dir = TestTempDir::new("calls-qmi-1289-init-err");
    let hangup_flag = dir.path().join("mm-terminated");
    let script = write_fake_mmcli(dir.path(), Some(r#"["qrtr0 (qmi)"]"#), Some(&hangup_flag));
    let qmi = FakeQmiVoice::single(vec![SimCall::cs_incoming(5, "+14155550199")]);
    qmi.with_server_mut(EP_MODEM0, |s| {
        s.get_info_qmi_error = Some(0x0003);
    });
    let svc = CallService::with_parts(
        dir.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script,
            Duration::from_secs(5),
            qmi.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc.watch_modem().await;
    let ringing = svc.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = svc.take_unpublished();

    let err = svc
        .decline(
            &ringing.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("could not end the incoming call"),
        "expected unconfirmed decline error, got: {err}"
    );
    assert!(
        !hangup_flag.exists(),
        "initial QMI error must NOT call mmcli --hangup (prevents synthetic Terminated)"
    );
    assert_eq!(svc.open_calls().len(), 1);
    assert_eq!(
        svc.open_call(&ringing.call_id).unwrap().state,
        CallState::RingingIn
    );
    assert!(svc.take_unpublished().is_empty());
}

#[tokio::test]
async fn row_1289_failed_qmi_reject_survives_reconcile_and_succeeds_on_retry() {
    // Finding 4: A failed QMI reject must NOT synthetically terminate ModemManager's D-Bus call.
    // A subsequent modem signal (reconcile) must keep the call RingingIn (NOT Missed), and a
    // second Decline after the transient error clears must succeed cleanly.
    let dir = TestTempDir::new("calls-qmi-1289-retry-card");
    let hangup_flag = dir.path().join("mm-terminated");
    let script = write_fake_mmcli(dir.path(), Some(r#"["qrtr0 (qmi)"]"#), Some(&hangup_flag));
    let qmi = FakeQmiVoice::single(vec![SimCall::cs_incoming(6, "+14155550199")]);
    qmi.with_server_mut(EP_MODEM0, |s| {
        s.manage_calls_qmi_error = Some(0x001A);
        s.end_call_qmi_error = Some(0x001A);
    });
    let svc = CallService::with_parts(
        dir.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script,
            Duration::from_secs(5),
            qmi.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc.watch_modem().await;
    let ringing = svc.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = svc.take_unpublished();

    let err1 = svc
        .decline(
            &ringing.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(err1.to_string().contains("could not end the incoming call"));
    assert!(
        !hangup_flag.exists(),
        "failed QMI reject must NOT force synthetic MM termination"
    );

    // Modem signal / reconcile runs while still ringing -> call MUST stay RingingIn, NOT Missed.
    let after_reconcile = svc.reconcile(12 * 60).await.unwrap();
    assert!(
        after_reconcile
            .iter()
            .all(|snap| !matches!(snap.state, CallState::Ended { .. })),
        "reconcile must not end a failed rejection as Missed: {after_reconcile:?}"
    );
    assert_eq!(
        svc.open_call(&ringing.call_id).unwrap().state,
        CallState::RingingIn
    );

    // Transient QMI failure clears; user retries Decline -> succeeds and records Declined.
    qmi.with_server_mut(EP_MODEM0, |s| {
        s.manage_calls_qmi_error = None;
        s.end_call_qmi_error = None;
    });
    let declined = svc
        .decline(
            &ringing.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("retry Decline should succeed once QMI recovers");
    assert_eq!(
        declined.state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
}

#[tokio::test]
async fn row_1289_qmi_retry_revalidates_competing_lines_and_stops_on_uncertainty() {
    // Finding 5A: Attempt 0 runs with no held line (sends 0x01 UDUB, call stays INCOMING). Before
    // attempt 1, another line enters HOLD -> attempt 1 MUST switch to 0x09 (RELEASE_SPECIFIED_CALL)
    // and keep the held line intact (FakeQmiVoice drops HOLD lines if 0x01 is sent!).
    let dir_hold = TestTempDir::new("calls-qmi-1289-retry-hold");
    let script_hold = write_fake_mmcli(dir_hold.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi_hold = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    qmi_hold.with_server_mut(EP_MODEM0, |s| {
        s.stick_incoming = true;
        s.on_manage_calls = Some(Box::new(|calls, seen| {
            if seen == 1 {
                // Another line moves onto HOLD after attempt 0; attempt 1 should now release id=3.
                calls.push(SimCall::cs_held(1, "+14155550101"));
            } else if seen == 2 {
                // Attempt 1 used targeted 0x09 -> release id=3 cleanly.
                if let Some(target) = calls.iter_mut().find(|c| c.id == 3) {
                    target.state = 0x09;
                }
            }
        }));
    });
    let svc_hold = CallService::with_parts(
        dir_hold.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_hold,
            Duration::from_secs(5),
            qmi_hold.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_hold.watch_modem().await;
    let ringing_hold = svc_hold.reconcile(12 * 60).await.unwrap().remove(0);
    svc_hold
        .decline(
            &ringing_hold.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("attempt 1 switched to RELEASE_SPECIFIED_CALL and succeeded");
    let pkts = qmi_hold.sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS);
    assert_eq!(
        pkts.len(),
        2,
        "expected attempt 0 (0x01) + attempt 1 (0x09)"
    );
    assert_eq!(pkts[0][10], 0x01, "attempt 0 should be UDUB 0x01");
    assert_eq!(
        pkts[1][10], 0x09,
        "attempt 1 must switch to RELEASE_SPECIFIED_CALL 0x09"
    );
    assert_eq!(
        qmi_hold.with_server_mut(EP_MODEM0, |s| s
            .calls
            .iter()
            .find(|c| c.id == 1)
            .unwrap()
            .state),
        0x06,
        "newly held line must NOT be dropped on retry"
    );

    // Finding 5B: Target becomes CONVERSATION (answered) while another line is HOLD -> stop
    // immediately with call_not_ringing, zero second MANAGE_CALLS, held line untouched.
    let dir_ans = TestTempDir::new("calls-qmi-1289-retry-answered");
    let script_ans = write_fake_mmcli(dir_ans.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi_ans = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    qmi_ans.with_server_mut(EP_MODEM0, |s| {
        s.stick_incoming = true;
        s.on_manage_calls = Some(Box::new(|calls, seen| {
            if seen == 1 {
                if let Some(target) = calls.iter_mut().find(|c| c.id == 3) {
                    target.state = 0x03; // CONVERSATION (answered)
                }
                calls.push(SimCall::cs_held(1, "+14155550101"));
            }
        }));
    });
    let svc_ans = CallService::with_parts(
        dir_ans.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_ans,
            Duration::from_secs(5),
            qmi_ans.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_ans.watch_modem().await;
    let ringing_ans = svc_ans.reconcile(12 * 60).await.unwrap().remove(0);
    let err_ans = svc_ans
        .decline(
            &ringing_ans.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        err_ans.to_string().contains("no longer ringing"),
        "got: {err_ans}"
    );
    assert_eq!(
        qmi_ans
            .sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS)
            .len(),
        1,
        "must stop immediately once target is answered"
    );
    assert_eq!(
        qmi_ans.with_server_mut(EP_MODEM0, |s| s
            .calls
            .iter()
            .find(|c| c.id == 1)
            .unwrap()
            .state),
        0x06,
        "held line must stay HOLD"
    );

    // Finding 5C: Verification GET_ALL_CALL_INFO fails after attempt 0 -> stop on uncertainty,
    // never blindly retry 0x01.
    let dir_unc = TestTempDir::new("calls-qmi-1289-retry-uncertain");
    let script_unc = write_fake_mmcli(dir_unc.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi_unc = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    qmi_unc.with_server_mut(EP_MODEM0, |s| {
        s.stick_incoming = true;
        s.fail_get_info_after = Some(1); // initial query succeeds; post-reject verification fails
    });
    let svc_unc = CallService::with_parts(
        dir_unc.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_unc,
            Duration::from_secs(5),
            qmi_unc.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_unc.watch_modem().await;
    let ringing_unc = svc_unc.reconcile(12 * 60).await.unwrap().remove(0);
    let err_unc = svc_unc
        .decline(
            &ringing_unc.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(err_unc
        .to_string()
        .contains("could not end the incoming call"));
    assert_eq!(
        qmi_unc
            .sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS)
            .len(),
        1,
        "must stop on uncertain baseband read instead of retrying UDUB"
    );
}

#[tokio::test]
async fn row_1289_qrtr_discovery_pins_watched_modem_and_refuses_ambiguous_servers() {
    // Finding 6A: Two VOICE servers on QRTR (node 0 and node 2) with identical call tables.
    // Watched modem reports `qrtr0 (qmi)` -> pins strictly to EP_MODEM0, sends 0 packets to EP_MODEM2.
    let dir_pin = TestTempDir::new("calls-qmi-1289-pin");
    let script_pin = write_fake_mmcli(dir_pin.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi_pin = FakeQmiVoice::multi(vec![
        (EP_MODEM0, vec![SimCall::cs_incoming(3, "+14155550199")]),
        (EP_MODEM2, vec![SimCall::cs_incoming(3, "+14155550199")]),
    ]);
    let svc_pin = CallService::with_parts(
        dir_pin.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_pin,
            Duration::from_secs(5),
            qmi_pin.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_pin.watch_modem().await;
    let ringing_pin = svc_pin.reconcile(12 * 60).await.unwrap().remove(0);
    svc_pin
        .decline(
            &ringing_pin.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("pinned qrtr0 endpoint should reject cleanly");
    assert_eq!(
        qmi_pin.total_sent(EP_MODEM2),
        0,
        "unwatched server must receive 0 packets"
    );
    assert_eq!(
        qmi_pin.with_server_mut(EP_MODEM2, |s| s.calls[0].state),
        0x02,
        "unwatched server's call must remain untouched"
    );

    // Finding 6B: Two VOICE servers with NO qrtr<N> binding on watched modem -> refuse ambiguous
    // routing without sending any reject command to either server.
    let dir_amb = TestTempDir::new("calls-qmi-1289-ambiguous");
    let script_amb = write_fake_mmcli(dir_amb.path(), None, None);
    let qmi_amb = FakeQmiVoice::multi(vec![
        (EP_MODEM0, vec![SimCall::cs_incoming(3, "+14155550199")]),
        (EP_MODEM2, vec![SimCall::cs_incoming(3, "+14155550199")]),
    ]);
    let svc_amb = CallService::with_parts(
        dir_amb.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_amb,
            Duration::from_secs(5),
            qmi_amb.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_amb.watch_modem().await;
    let ringing_amb = svc_amb.reconcile(12 * 60).await.unwrap().remove(0);
    let err_amb = svc_amb
        .decline(
            &ringing_amb.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(err_amb
        .to_string()
        .contains("could not end the incoming call"));
    assert_eq!(qmi_amb.total_sent(EP_MODEM0), 0);
    assert_eq!(qmi_amb.total_sent(EP_MODEM2), 0);
    assert_eq!(
        qmi_amb.with_server_mut(EP_MODEM0, |s| s.calls[0].state),
        0x02
    );
    assert_eq!(
        qmi_amb.with_server_mut(EP_MODEM2, |s| s.calls[0].state),
        0x02
    );
}

#[tokio::test]
async fn row_1289_stalled_qmi_transport_bounded_by_deadline_without_late_reject() {
    // Finding 7: A QRTR send/exchange stalled in the kernel (`qrtr_tx_wait`) ignores SO_SNDTIMEO.
    // The async caller must still return at the decline deadline AND prevent any late reject
    // command if the stalled thread unblocks afterwards.
    struct StalledQmiVoice {
        gate: (Mutex<bool>, Condvar),
        rejects_sent: AtomicUsize,
        query_entered: AtomicBool,
    }

    impl QmiVoiceTransport for StalledQmiVoice {
        fn discover_endpoints(
            &self,
            _deadline: Instant,
        ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
            Ok(vec![EP_MODEM0])
        }

        fn exchange_on(
            &self,
            _endpoint: QmiVoiceEndpoint,
            request: &[u8],
            _timeout: Duration,
        ) -> Result<Vec<u8>, QmiTransportError> {
            let txn_id = u16::from_le_bytes([request[1], request[2]]);
            let msg_id = u16::from_le_bytes([request[3], request[4]]);
            if msg_id == QMI_VOICE_MSG_GET_ALL_CALL_INFO {
                self.query_entered.store(true, Ordering::SeqCst);
                let (lock, cv) = &self.gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    let (guard, _) = cv.wait_timeout(released, Duration::from_secs(5)).unwrap();
                    released = guard;
                    if !*released {
                        return Err(QmiTransportError::Timeout);
                    }
                }
                let ok_tlv = [0u8, 0, 0, 0];
                let info = [1u8, 3, 0x02, 0x00, 0x02, 0x04, 0x00, 0x00];
                let num = b"+14155550199";
                let mut nums = vec![1u8, 3, 0x00, num.len() as u8];
                nums.extend_from_slice(num);
                return Ok(FakeQmiVoice::build_response(
                    txn_id,
                    msg_id,
                    &[(0x02, &ok_tlv), (0x10, &info), (0x11, &nums)],
                ));
            }
            self.rejects_sent.fetch_add(1, Ordering::SeqCst);
            Ok(FakeQmiVoice::build_response(
                txn_id,
                msg_id,
                &[(0x02, &[0u8, 0, 0, 0])],
            ))
        }
    }

    let dir = TestTempDir::new("calls-qmi-1289-stalled");
    let script = write_fake_mmcli(dir.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let stalled = Arc::new(StalledQmiVoice {
        gate: (Mutex::new(false), Condvar::new()),
        rejects_sent: AtomicUsize::new(0),
        query_entered: AtomicBool::new(false),
    });
    let svc = CallService::with_parts_and_decline_timeout(
        dir.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script,
            Duration::from_secs(5),
            stalled.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
        Duration::from_millis(350),
    );
    svc.watch_modem().await;
    let ringing = svc.reconcile(12 * 60).await.unwrap().remove(0);

    let start = Instant::now();
    let err = svc
        .decline(
            &ringing.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    let elapsed = start.elapsed();

    assert!(
        stalled.query_entered.load(Ordering::SeqCst),
        "test must reach the stalled QMI transport"
    );
    assert!(
        err.to_string().contains("could not end the incoming call"),
        "expected bounded decline timeout refusal, got: {err}"
    );
    assert!(
        elapsed < Duration::from_millis(1200),
        "caller wait must be bounded by decline deadline even when transport stalls; took {elapsed:?}"
    );
    assert_eq!(svc.open_calls().len(), 1);

    // Now unblock the stalled transport thread and verify it does NOT emit a late reject command.
    {
        let (lock, cv) = &stalled.gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        stalled.rejects_sent.load(Ordering::SeqCst),
        0,
        "unblocked transport after deadline must NEVER issue a late QMI reject"
    );
}
