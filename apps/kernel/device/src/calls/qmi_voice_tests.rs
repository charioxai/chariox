// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
    QmiCancelToken, QmiTransportError, QmiVoiceEndpoint, QmiVoiceTransport, QMI_VOICE_MSG_END_CALL,
    QMI_VOICE_MSG_GET_ALL_CALL_INFO, QMI_VOICE_MSG_MANAGE_CALLS,
};
use super::{CallAudioUse, CallService};
use crate::local::{CallActor, CallEndReason, CallState};
use crate::test_support::TestTempDir;

const EP_MODEM0: QmiVoiceEndpoint = QmiVoiceEndpoint { node: 0, port: 10 };
const EP_MODEM0_ALT: QmiVoiceEndpoint = QmiVoiceEndpoint { node: 0, port: 11 };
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
            call_type: 0x00, // CALL_TYPE_VOICE_V02 (CS)
            direction: 0x02, // MT
            number,
        }
    }

    fn cs_waiting(id: u8, number: &'static str) -> Self {
        Self {
            id,
            state: 0x07,     // WAITING
            call_type: 0x00, // CS
            direction: 0x02, // MT
            number,
        }
    }

    fn cs_active(id: u8, number: &'static str) -> Self {
        Self {
            id,
            state: 0x03,     // CONVERSATION
            call_type: 0x00, // CS
            direction: 0x01, // MO
            number,
        }
    }

    fn cs_held(id: u8, number: &'static str) -> Self {
        Self {
            id,
            state: 0x06,     // HOLD
            call_type: 0x00, // CS
            direction: 0x01, // MO
            number,
        }
    }
}

type GetInfoOverride = Box<dyn Fn(u16, usize, &mut Vec<SimCall>) -> Option<Vec<u8>> + Send>;
type ManageCallsHook = Box<dyn Fn(&mut Vec<SimCall>, usize) + Send>;

struct ServerState {
    calls: Vec<SimCall>,
    sent: Vec<Vec<u8>>,
    stick_incoming: bool,
    get_info_qmi_error: Option<u16>,
    /// Optional per-query override for GET_ALL_CALL_INFO (1-based query index).
    on_get_info: Option<GetInfoOverride>,
    get_info_queries: usize,
    manage_calls_qmi_error: Option<u16>,
    end_call_qmi_error: Option<u16>,
    /// Optional hook mutating the server's call table right after a MANAGE_CALLS response.
    on_manage_calls: Option<ManageCallsHook>,
    manage_calls_seen: usize,
}

impl ServerState {
    fn new(calls: Vec<SimCall>) -> Self {
        Self {
            calls,
            sent: Vec::new(),
            stick_incoming: false,
            get_info_qmi_error: None,
            on_get_info: None,
            get_info_queries: 0,
            manage_calls_qmi_error: None,
            end_call_qmi_error: None,
            on_manage_calls: None,
            manage_calls_seen: 0,
        }
    }
}

struct FakeQmiVoice {
    discover_result: Mutex<Result<Vec<QmiVoiceEndpoint>, QmiTransportError>>,
    servers: Mutex<BTreeMap<(u32, u32), ServerState>>,
}

impl FakeQmiVoice {
    fn single(calls: Vec<SimCall>) -> Arc<Self> {
        let mut servers = BTreeMap::new();
        servers.insert((EP_MODEM0.node, EP_MODEM0.port), ServerState::new(calls));
        Arc::new(Self {
            discover_result: Mutex::new(Ok(vec![EP_MODEM0])),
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
            discover_result: Mutex::new(Ok(endpoints)),
            servers: Mutex::new(servers),
        })
    }

    fn with_discover_result(result: Result<Vec<QmiVoiceEndpoint>, QmiTransportError>) -> Arc<Self> {
        Arc::new(Self {
            discover_result: Mutex::new(result),
            servers: Mutex::new(BTreeMap::new()),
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
        _cancel: &QmiCancelToken,
    ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
        self.discover_result.lock().unwrap().clone()
    }

    fn exchange_on(
        &self,
        endpoint: QmiVoiceEndpoint,
        request: &[u8],
        _timeout: Duration,
        _cancel: &QmiCancelToken,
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
                let query_idx = server.get_info_queries;
                if let Some(hook) = server.on_get_info.take() {
                    let custom = hook(txn_id, query_idx, &mut server.calls);
                    server.on_get_info = Some(hook);
                    if let Some(raw) = custom {
                        return Ok(raw);
                    }
                }
                if let Some(err_code) = server.get_info_qmi_error {
                    let err_tlv = Self::error_tlv(err_code);
                    return Ok(Self::build_response(txn_id, msg_id, &[(0x02, &err_tlv)]));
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
                let seen = server.manage_calls_seen;
                if let Some(err_code) = server.manage_calls_qmi_error {
                    if let Some(hook) = server.on_manage_calls.take() {
                        hook(&mut server.calls, seen);
                        server.on_manage_calls = Some(hook);
                    }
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
                //   incoming/waiting CS calls (ignoring call_id), and does NOT act on VoIP (0x02).
                // - sups 0x09 (RELEASE_SPECIFIED_CALL) acts ONLY on `call_id`.
                match sups {
                    Some(0x01) => {
                        for c in &mut server.calls {
                            if c.state == 0x06 {
                                c.state = 0x09; // UDUB releases HELD calls!
                            } else if !server.stick_incoming
                                && matches!(c.state, 0x02 | 0x07 | 0x0A | 0x0B)
                                && !matches!(c.call_type, 0x02 | 0x03 | 0x0B)
                            {
                                c.state = 0x09;
                            }
                        }
                    }
                    Some(0x09) if !server.stick_incoming => {
                        if let Some(cid) = call_id {
                            for c in &mut server.calls {
                                if c.id == cid {
                                    c.state = 0x09;
                                }
                            }
                        }
                    }
                    _ => {}
                }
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

fn write_fake_mmcli_with_number(
    dir: &Path,
    ports_json: Option<&str>,
    hangup_flag: Option<&Path>,
    number: &str,
    incoming_state: &str,
) -> String {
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
      echo '{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/7","properties":{{"number":"{number}","direction":"incoming","state":"terminated","state-reason":"terminated","multiparty":"no","audio-port":"--"}}}}}}'
    else
      echo '{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/7","properties":{{"number":"{number}","direction":"incoming","state":"{incoming_state}","state-reason":"incoming-new","multiparty":"no","audio-port":"--"}}}}}}'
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

fn write_fake_mmcli(dir: &Path, ports_json: Option<&str>, hangup_flag: Option<&Path>) -> String {
    write_fake_mmcli_with_number(dir, ports_json, hangup_flag, "+14155550199", "ringing-in")
}

#[cfg(target_os = "linux")]
#[test]
fn row_1289_qrtr_bind_preserves_kernel_local_node() {
    use super::qmi_voice::{local_qrtr_bind_addr, QrtrQmiVoiceTransport, SockAddrQrtr};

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

#[cfg(target_os = "linux")]
#[test]
fn row_1289_cancel_token_interrupts_real_linux_blocking_syscall() {
    let mut fds = [0i32; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let rfd = fds[0];
    let wfd = fds[1];

    let token = Arc::new(QmiCancelToken::new());
    let worker_token = Arc::clone(&token);
    let entered = Arc::new(AtomicBool::new(false));
    let worker_entered = Arc::clone(&entered);

    let handle = std::thread::spawn(move || {
        let mut byte = [0u8; 1];
        worker_entered.store(true, Ordering::SeqCst);
        worker_token
            .run_interruptible_syscall(|| unsafe { libc::read(rfd, byte.as_mut_ptr().cast(), 1) })
    });

    while !entered.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(2));
    }
    std::thread::sleep(Duration::from_millis(20));
    let cancel_started = Instant::now();
    token.cancel();

    let result = handle.join().unwrap();
    unsafe {
        libc::close(rfd);
        libc::close(wfd);
    }
    let err = result.unwrap_err();
    assert_eq!(
        err.raw_os_error(),
        Some(libc::EINTR),
        "cancel() must interrupt a real blocking Linux syscall with EINTR; got {err:?}"
    );
    assert!(
        cancel_started.elapsed() < Duration::from_millis(250),
        "interruption must complete promptly"
    );
}

#[tokio::test]
async fn row_1289_qmi_decline_sends_idl_udub_or_voip_end_call_and_protects_other_lines() {
    // 1. Lone CS incoming call (call_type literal 0x00) -> VOICE_MANAGE_CALLS (0x0031) with
    //    TLV 0x01 = 0x01 (UDUB), NO TLV 0x10 call_id (per QMI IDL), TLV 0x11 = USER_BUSY.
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

    // 3. Finding 1: VoIP/VoLTE wire byte is literal 0x02 (CALL_TYPE_VOICE_IP_V02), NOT 0x09
    //    (EMERGENCY). Must send VOICE_END_CALL (0x0021) with USER_BUSY and 0 MANAGE_CALLS.
    let dir3 = TestTempDir::new("calls-qmi-1289-voip-02");
    let script3 = write_fake_mmcli(dir3.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi3 = FakeQmiVoice::single(vec![SimCall {
        id: 8,
        state: 0x02,
        call_type: 0x02, // literal wire byte CALL_TYPE_VOICE_IP_V02
        direction: 0x02,
        number: "+14155550199",
    }]);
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
    .expect("VoIP call (wire byte 0x02) rejected via VOICE_END_CALL with USER_BUSY");
    assert_eq!(
        qmi3.sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS)
            .len(),
        0,
        "VoIP incoming call (0x02) must never use CS MANAGE_CALLS"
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
async fn row_1289_call_waiting_line_accepted_and_active_line_protected() {
    // Finding 2 (QMI + MM): Active line (Call/7) alongside incoming call-waiting line (Call/8,
    // ModemManager state="waiting", QMI state=0x07). Decline must accept Waiting, reach QMI,
    // reject only the waiting line, and leave the active line untouched.
    let dir = TestTempDir::new("calls-qmi-1289-waiting");
    let flag_call8 = dir.path().join("call8-terminated");
    let script = dir.path().join("mmcli");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
case "$*" in
  "-J -L") echo '{{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}}' ;;
  "-J -m 0") echo '{{"modem":{{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{{"manufacturer":"QUALCOMM","model":"SDM845","state":"registered","own-numbers":["+14155550100"],"ports":["qrtr0 (qmi)"]}},"voice":{{"call":["/org/freedesktop/ModemManager1/Call/7","/org/freedesktop/ModemManager1/Call/8"]}}}}}}' ;;
  "-J -m 0 --voice-list-calls") echo '{{"modem.voice.call":["/org/freedesktop/ModemManager1/Call/7","/org/freedesktop/ModemManager1/Call/8"]}}' ;;
  "-J -m 0 -o 7") echo '{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/7","properties":{{"number":"+14155550101","direction":"outgoing","state":"active","state-reason":"accepted","multiparty":"no","audio-port":"--"}}}}}}' ;;
  "-J -m 0 -o 8")
    if [ -f "{flag}" ]; then
      echo '{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/8","properties":{{"number":"+14155550199","direction":"incoming","state":"terminated","state-reason":"terminated","multiparty":"no","audio-port":"--"}}}}}}'
    else
      echo '{{"call":{{"dbus-path":"/org/freedesktop/ModemManager1/Call/8","properties":{{"number":"+14155550199","direction":"incoming","state":"waiting","state-reason":"incoming-new","multiparty":"no","audio-port":"--"}}}}}}'
    fi
    ;;
  "-m 0 -o 8 --hangup") touch "{flag}"; exit 0 ;;
  *) exit 2 ;;
esac
"#,
            flag = flag_call8.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let qmi = FakeQmiVoice::single(vec![
        SimCall::cs_active(1, "+14155550101"),
        SimCall::cs_waiting(4, "+14155550199"),
    ]);
    let svc = CallService::with_parts(
        dir.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script.display().to_string(),
            Duration::from_secs(5),
            qmi.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc.watch_modem().await;
    let calls = svc.reconcile(12 * 60).await.unwrap();
    let waiting = calls
        .iter()
        .find(|c| c.state == CallState::RingingIn)
        .expect("waiting call surfaced as RingingIn")
        .clone();

    let declined = svc
        .decline(
            &waiting.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("call-waiting Decline must succeed via QMI");
    assert_eq!(
        declined.state,
        CallState::Ended {
            reason: CallEndReason::Declined
        }
    );
    assert_eq!(
        qmi.with_server_mut(EP_MODEM0, |s| s
            .calls
            .iter()
            .find(|c| c.id == 1)
            .unwrap()
            .state),
        0x03,
        "active call must remain CONVERSATION untouched"
    );
    assert_eq!(
        qmi.with_server_mut(EP_MODEM0, |s| s
            .calls
            .iter()
            .find(|c| c.id == 4)
            .unwrap()
            .state),
        0x09,
        "waiting call must be ended on baseband"
    );
}

#[tokio::test]
async fn row_1289_initial_qmi_error_and_discovery_failures_never_fallback_to_mmcli() {
    // 1. Initial GET_ALL_CALL_INFO QMI service error on pinned qrtr0 -> fail closed, 0 mmcli hangup.
    let dir1 = TestTempDir::new("calls-qmi-1289-init-err");
    let flag1 = dir1.path().join("mm-terminated");
    let script1 = write_fake_mmcli(dir1.path(), Some(r#"["qrtr0 (qmi)"]"#), Some(&flag1));
    let qmi1 = FakeQmiVoice::single(vec![SimCall::cs_incoming(5, "+14155550199")]);
    qmi1.with_server_mut(EP_MODEM0, |s| {
        s.get_info_qmi_error = Some(0x0003);
    });
    let svc1 = CallService::with_parts(
        dir1.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script1,
            Duration::from_secs(5),
            qmi1,
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc1.watch_modem().await;
    let r1 = svc1.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = svc1.take_unpublished();
    let e1 = svc1
        .decline(
            &r1.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(e1.to_string().contains("could not end the incoming call"));
    assert!(
        !flag1.exists(),
        "initial QMI error must NOT call mmcli --hangup"
    );
    assert_eq!(
        svc1.open_call(&r1.call_id).unwrap().state,
        CallState::RingingIn
    );
    assert!(svc1.take_unpublished().is_empty());

    // 2. Finding 5A: Pinned qrtr0 modem with EMPTY discovery -> call_decline_not_confirmed, 0 hangup.
    let dir2 = TestTempDir::new("calls-qmi-1289-empty-disc");
    let flag2 = dir2.path().join("mm-terminated");
    let script2 = write_fake_mmcli(dir2.path(), Some(r#"["qrtr0 (qmi)"]"#), Some(&flag2));
    let svc2 = CallService::with_parts(
        dir2.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script2,
            Duration::from_secs(5),
            FakeQmiVoice::with_discover_result(Ok(vec![])),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc2.watch_modem().await;
    let r2 = svc2.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = svc2.take_unpublished();
    let e2 = svc2
        .decline(
            &r2.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(e2.to_string().contains("could not end the incoming call"));
    assert!(
        !flag2.exists(),
        "empty discovery on qrtr0 must NOT call mmcli --hangup"
    );
    assert_eq!(
        svc2.open_call(&r2.call_id).unwrap().state,
        CallState::RingingIn
    );
    assert!(svc2.take_unpublished().is_empty());

    // 3. Finding 5B: Pinned qrtr0 modem with Unavailable discovery -> call_decline_not_confirmed, 0 hangup.
    let dir3 = TestTempDir::new("calls-qmi-1289-unavail-disc");
    let flag3 = dir3.path().join("mm-terminated");
    let script3 = write_fake_mmcli(dir3.path(), Some(r#"["qrtr0 (qmi)"]"#), Some(&flag3));
    let svc3 = CallService::with_parts(
        dir3.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script3,
            Duration::from_secs(5),
            FakeQmiVoice::with_discover_result(Err(QmiTransportError::Unavailable(
                "qrtr-ns down".into(),
            ))),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc3.watch_modem().await;
    let r3 = svc3.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = svc3.take_unpublished();
    let e3 = svc3
        .decline(
            &r3.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(e3.to_string().contains("could not end the incoming call"));
    assert!(
        !flag3.exists(),
        "Unavailable QRTR on qrtr0 must NOT call mmcli --hangup"
    );
    assert_eq!(
        svc3.open_call(&r3.call_id).unwrap().state,
        CallState::RingingIn
    );
    assert!(svc3.take_unpublished().is_empty());
}

#[tokio::test]
async fn row_1289_failed_qmi_reject_survives_reconcile_and_succeeds_on_retry() {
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
    assert!(!hangup_flag.exists());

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
async fn row_1289_qmi_retry_requires_final_read_and_rechecks_anonymous_identity() {
    // 1. Finding 3A: Query 1 finds A ringing. Attempt 0 UDUB runs. Query 2 (immediate) still sees
    //    A ringing. During the 150ms delay A is answered and B moves to HOLD, then Query 3 (final
    //    read) returns a QMI error. Must NOT retry UDUB on stale Query 2, and B must stay HOLD!
    let dir_q3 = TestTempDir::new("calls-qmi-1289-q3-fail");
    let script_q3 = write_fake_mmcli(dir_q3.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi_q3 = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    qmi_q3.with_server_mut(EP_MODEM0, |s| {
        s.stick_incoming = true;
        s.on_get_info = Some(Box::new(|txn_id, query_idx, calls| {
            if query_idx == 3 {
                // During the delay, A was answered and B went on HOLD, and Query 3 errors.
                if let Some(a) = calls.iter_mut().find(|c| c.id == 3) {
                    a.state = 0x03; // CONVERSATION
                }
                calls.push(SimCall::cs_held(1, "+14155550101"));
                let err_tlv = FakeQmiVoice::error_tlv(0x0003);
                return Some(FakeQmiVoice::build_response(
                    txn_id,
                    QMI_VOICE_MSG_GET_ALL_CALL_INFO,
                    &[(0x02, &err_tlv)],
                ));
            }
            None
        }));
    });
    let svc_q3 = CallService::with_parts(
        dir_q3.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_q3,
            Duration::from_secs(5),
            qmi_q3.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_q3.watch_modem().await;
    let r_q3 = svc_q3.reconcile(12 * 60).await.unwrap().remove(0);
    let err_q3 = svc_q3
        .decline(
            &r_q3.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(err_q3
        .to_string()
        .contains("could not end the incoming call"));
    assert_eq!(
        qmi_q3
            .sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS)
            .len(),
        1,
        "failed Query 3 must block retry instead of re-using stale Query 2"
    );
    assert_eq!(
        qmi_q3.with_server_mut(EP_MODEM0, |s| s
            .calls
            .iter()
            .find(|c| c.id == 1)
            .unwrap()
            .state),
        0x06,
        "held line B must remain HOLD"
    );

    // 2. Finding 3B: Anonymous target (`number = ""`), MANAGE_CALLS returns QMI error and before
    //    the END_CALL fallback recheck, call ID 3 is reused by a NUMBERED incoming caller ->
    //    must refuse with call_not_found and send 0 VOICE_END_CALL packets.
    let dir_anon = TestTempDir::new("calls-qmi-1289-anon-recheck");
    let script_anon = write_fake_mmcli_with_number(
        dir_anon.path(),
        Some(r#"["qrtr0 (qmi)"]"#),
        None,
        "",
        "ringing-in",
    );
    let qmi_anon = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "")]);
    qmi_anon.with_server_mut(EP_MODEM0, |s| {
        s.manage_calls_qmi_error = Some(0x001A);
        s.on_manage_calls = Some(Box::new(|calls, _| {
            // Anonymous call ended and ID 3 was reused by a numbered caller!
            calls[0].number = "+14155550200";
        }));
    });
    let svc_anon = CallService::with_parts(
        dir_anon.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_anon,
            Duration::from_secs(5),
            qmi_anon.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_anon.watch_modem().await;
    let r_anon = svc_anon.reconcile(12 * 60).await.unwrap().remove(0);
    let err_anon = svc_anon
        .decline(
            &r_anon.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        err_anon.to_string().contains("already ended"),
        "expected call_not_found when anonymous call ID was reused by numbered caller, got: {err_anon}"
    );
    assert_eq!(
        qmi_anon
            .sent_packets(EP_MODEM0, QMI_VOICE_MSG_END_CALL)
            .len(),
        0,
        "must not send VOICE_END_CALL against a reused call ID now belonging to a numbered caller"
    );

    // 3. Competing HOLD line appears between attempt 0 and attempt 1 -> attempt 1 switches to 0x09.
    let dir_hold = TestTempDir::new("calls-qmi-1289-retry-hold");
    let script_hold = write_fake_mmcli(dir_hold.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi_hold = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    qmi_hold.with_server_mut(EP_MODEM0, |s| {
        s.stick_incoming = true;
        s.on_manage_calls = Some(Box::new(|calls, seen| {
            if seen == 1 {
                calls.push(SimCall::cs_held(1, "+14155550101"));
            } else if seen == 2 {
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
    let r_hold = svc_hold.reconcile(12 * 60).await.unwrap().remove(0);
    svc_hold
        .decline(
            &r_hold.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("attempt 1 switched to 0x09 and succeeded");
    let pkts = qmi_hold.sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS);
    assert_eq!(pkts.len(), 2);
    assert_eq!(pkts[0][10], 0x01);
    assert_eq!(pkts[1][10], 0x09);
    assert_eq!(
        qmi_hold.with_server_mut(EP_MODEM0, |s| s
            .calls
            .iter()
            .find(|c| c.id == 1)
            .unwrap()
            .state),
        0x06
    );
}

#[tokio::test]
async fn row_1289_qrtr_pinning_and_unbound_qmi_modem_isolation() {
    // 1. Pinned qrtr0 with two QRTR nodes -> talks ONLY to EP_MODEM0, 0 packets to EP_MODEM2.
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
    let r_pin = svc_pin.reconcile(12 * 60).await.unwrap().remove(0);
    svc_pin
        .decline(
            &r_pin.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("pinned qrtr0 endpoint should reject cleanly");
    assert_eq!(qmi_pin.total_sent(EP_MODEM2), 0);
    assert_eq!(
        qmi_pin.with_server_mut(EP_MODEM2, |s| s.calls[0].state),
        0x02
    );

    // 2. Finding 6A: Unbound USB QMI modem (`cdc-wdm0 (qmi)`) with an unrelated local QRTR VOICE
    //    server having a withheld incoming call -> MUST send 0 packets to the QRTR server!
    let dir_usb = TestTempDir::new("calls-qmi-1289-usb-qmi");
    let script_usb = write_fake_mmcli_with_number(
        dir_usb.path(),
        Some(r#"["cdc-wdm0 (qmi)"]"#),
        None,
        "",
        "ringing-in",
    );
    let qmi_usb = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "")]);
    let svc_usb = CallService::with_parts(
        dir_usb.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_usb,
            Duration::from_secs(5),
            qmi_usb.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_usb.watch_modem().await;
    let r_usb = svc_usb.reconcile(12 * 60).await.unwrap().remove(0);
    svc_usb
        .decline(
            &r_usb.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("USB QMI modem uses its own mmcli path without touching QRTR");
    assert_eq!(
        qmi_usb.total_sent(EP_MODEM0),
        0,
        "unbound USB QMI modem must NEVER query or mutate an unrelated local QRTR server"
    );
    assert_eq!(
        qmi_usb.with_server_mut(EP_MODEM0, |s| s.calls[0].state),
        0x02,
        "unrelated QRTR server's withheld call must stay INCOMING untouched"
    );

    // 3. Finding 6B: Missing port metadata with one unrelated local QRTR server -> 0 QRTR packets,
    //    NO generic `--hangup` fallback, retryable `call_decline_failed`, RingingIn kept, nothing published.
    let dir_none = TestTempDir::new("calls-qmi-1289-no-ports");
    let flag_none = dir_none.path().join("mm-terminated");
    let script_none = write_fake_mmcli(dir_none.path(), None, Some(&flag_none));
    let qmi_none = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    let svc_none = CallService::with_parts(
        dir_none.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_none,
            Duration::from_secs(5),
            qmi_none.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_none.watch_modem().await;
    let r_none = svc_none.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = svc_none.take_unpublished();
    let err_none = svc_none
        .decline(
            &r_none.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(
            &err_none,
            crate::error::DaemonError::RelayTransport {
                code,
                retryable: true,
                ..
            } if code == "call_decline_failed"
        ),
        "missing port metadata must return retryable call_decline_failed, got: {err_none:?}"
    );
    assert!(
        !flag_none.exists(),
        "missing port metadata must never fall through to mmcli --hangup"
    );
    assert_eq!(
        svc_none.open_call(&r_none.call_id).unwrap().state,
        CallState::RingingIn
    );
    assert!(svc_none.take_unpublished().is_empty());
    assert_eq!(qmi_none.total_sent(EP_MODEM0), 0);
    assert_eq!(
        qmi_none.with_server_mut(EP_MODEM0, |s| s.calls[0].state),
        0x02
    );

    // 4. Two VOICE servers on the SAME pinned node 0 -> refuses ambiguous routing, 0 packets.
    let dir_amb = TestTempDir::new("calls-qmi-1289-amb-same-node");
    let script_amb = write_fake_mmcli(dir_amb.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi_amb = FakeQmiVoice::multi(vec![
        (EP_MODEM0, vec![SimCall::cs_incoming(3, "+14155550199")]),
        (EP_MODEM0_ALT, vec![SimCall::cs_incoming(3, "+14155550199")]),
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
    let r_amb = svc_amb.reconcile(12 * 60).await.unwrap().remove(0);
    let err_amb = svc_amb
        .decline(
            &r_amb.call_id,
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
    assert_eq!(qmi_amb.total_sent(EP_MODEM0_ALT), 0);
}

#[tokio::test]
async fn row_1289_malformed_verification_packets_never_confirm_release() {
    // Finding 7A: After MANAGE_CALLS ACK, 0x002F verification returns a matching 7-byte header
    // with ZERO TLVs (missing mandatory TLV 0x02) while the line still rings -> MUST refuse,
    // never call mmcli --hangup, never record Declined.
    let dir_no02 = TestTempDir::new("calls-qmi-1289-malformed-no02");
    let flag_no02 = dir_no02.path().join("mm-terminated");
    let script_no02 = write_fake_mmcli(
        dir_no02.path(),
        Some(r#"["qrtr0 (qmi)"]"#),
        Some(&flag_no02),
    );
    let qmi_no02 = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    qmi_no02.with_server_mut(EP_MODEM0, |s| {
        s.stick_incoming = true;
        s.on_get_info = Some(Box::new(|txn_id, query_idx, _| {
            if query_idx >= 2 {
                // Header with 0 payload bytes (missing mandatory result TLV 0x02).
                return Some(FakeQmiVoice::build_response(
                    txn_id,
                    QMI_VOICE_MSG_GET_ALL_CALL_INFO,
                    &[],
                ));
            }
            None
        }));
    });
    let svc_no02 = CallService::with_parts(
        dir_no02.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_no02,
            Duration::from_secs(5),
            qmi_no02,
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_no02.watch_modem().await;
    let r_no02 = svc_no02.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = svc_no02.take_unpublished();
    let e_no02 = svc_no02
        .decline(
            &r_no02.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(e_no02
        .to_string()
        .contains("could not end the incoming call"));
    assert!(
        !flag_no02.exists(),
        "missing TLV 0x02 must NOT trigger mmcli --hangup"
    );
    assert!(svc_no02.take_unpublished().is_empty());

    // Finding 7B: After MANAGE_CALLS ACK, 0x002F returns TLV 0x02=OK + truncated TLV 0x10=[0x01]
    // (declares count 1 with 0 record bytes!) while the line still rings -> MUST refuse, never
    // call mmcli --hangup, never record Declined.
    let dir_trunc = TestTempDir::new("calls-qmi-1289-malformed-trunc10");
    let flag_trunc = dir_trunc.path().join("mm-terminated");
    let script_trunc = write_fake_mmcli(
        dir_trunc.path(),
        Some(r#"["qrtr0 (qmi)"]"#),
        Some(&flag_trunc),
    );
    let qmi_trunc = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    qmi_trunc.with_server_mut(EP_MODEM0, |s| {
        s.stick_incoming = true;
        s.on_get_info = Some(Box::new(|txn_id, query_idx, _| {
            if query_idx >= 2 {
                let ok_tlv = [0u8, 0, 0, 0];
                let bad_info = [1u8]; // count=1, 0 bytes of records!
                return Some(FakeQmiVoice::build_response(
                    txn_id,
                    QMI_VOICE_MSG_GET_ALL_CALL_INFO,
                    &[(0x02, &ok_tlv), (0x10, &bad_info)],
                ));
            }
            None
        }));
    });
    let svc_trunc = CallService::with_parts(
        dir_trunc.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script_trunc,
            Duration::from_secs(5),
            qmi_trunc,
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    svc_trunc.watch_modem().await;
    let r_trunc = svc_trunc.reconcile(12 * 60).await.unwrap().remove(0);
    let _ = svc_trunc.take_unpublished();
    let e_trunc = svc_trunc
        .decline(
            &r_trunc.call_id,
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(e_trunc
        .to_string()
        .contains("could not end the incoming call"));
    assert!(
        !flag_trunc.exists(),
        "truncated TLV 0x10 must NOT trigger mmcli --hangup"
    );
    assert!(svc_trunc.take_unpublished().is_empty());
}

#[tokio::test]
async fn row_1289_stalled_mutating_send_interrupted_on_timeout_with_zero_delivery() {
    // Finding 4: Stall the MUTATING VOICE_MANAGE_CALLS (0x0031) send itself (mirroring Linux
    // `qrtr_tx_wait` blocked at destination high watermark). On timeout, `cancel.cancel()`
    // interrupts the blocked send; resuming transmit credit AFTER timeout delivers ZERO packets.
    struct StalledMutatingSend {
        tx_resumed: (Mutex<bool>, Condvar),
        mutating_entered: AtomicBool,
        delivered_to_modem: AtomicUsize,
    }

    impl QmiVoiceTransport for StalledMutatingSend {
        fn discover_endpoints(
            &self,
            _deadline: Instant,
            _cancel: &QmiCancelToken,
        ) -> Result<Vec<QmiVoiceEndpoint>, QmiTransportError> {
            Ok(vec![EP_MODEM0])
        }

        fn exchange_on(
            &self,
            _endpoint: QmiVoiceEndpoint,
            request: &[u8],
            _timeout: Duration,
            cancel: &QmiCancelToken,
        ) -> Result<Vec<u8>, QmiTransportError> {
            let txn_id = u16::from_le_bytes([request[1], request[2]]);
            let msg_id = u16::from_le_bytes([request[3], request[4]]);
            let ok_tlv = [0u8, 0, 0, 0];
            if msg_id == QMI_VOICE_MSG_GET_ALL_CALL_INFO {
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
            // Mutating send (0x0031 or 0x0021): stall waiting for TX flow-control resume OR
            // interruptible cancellation (mirroring `wait_event_interruptible_locked_irq`).
            self.mutating_entered.store(true, Ordering::SeqCst);
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if cancel.is_cancelled() {
                    // Kernel frees skb without transmitting!
                    return Err(QmiTransportError::Timeout);
                }
                {
                    let (lock, _) = &self.tx_resumed;
                    if *lock.lock().unwrap() {
                        break;
                    }
                }
                if cancel.wait_timeout(Duration::from_millis(10)) {
                    return Err(QmiTransportError::Timeout);
                }
            }
            if cancel.is_cancelled() {
                return Err(QmiTransportError::Timeout);
            }
            self.delivered_to_modem.fetch_add(1, Ordering::SeqCst);
            Ok(FakeQmiVoice::build_response(
                txn_id,
                msg_id,
                &[(0x02, &ok_tlv)],
            ))
        }
    }

    let dir = TestTempDir::new("calls-qmi-1289-stalled-mut");
    let script = write_fake_mmcli(dir.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let stalled = Arc::new(StalledMutatingSend {
        tx_resumed: (Mutex::new(false), Condvar::new()),
        mutating_entered: AtomicBool::new(false),
        delivered_to_modem: AtomicUsize::new(0),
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
        stalled.mutating_entered.load(Ordering::SeqCst),
        "test must stall inside the mutating VOICE_MANAGE_CALLS send itself"
    );
    assert!(err.to_string().contains("could not end the incoming call"));
    assert!(
        elapsed < Duration::from_millis(1200),
        "caller wait must be bounded by decline deadline; took {elapsed:?}"
    );
    assert_eq!(svc.open_calls().len(), 1);

    // Resume modem TX flow control AFTER timeout and confirm ZERO late delivery.
    {
        let (lock, cv) = &stalled.tx_resumed;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        stalled.delivered_to_modem.load(Ordering::SeqCst),
        0,
        "interrupted mutating send must deliver ZERO packets after timeout resume"
    );
}

#[tokio::test]
async fn row_1289_port_lookup_failure_timeout_and_bad_json_never_run_hangup_and_recover() {
    // Sol functional P2 regression: when the QMI port binding is not cached yet and
    // `mmcli -J -m 0` errors, stalls past its 250 ms lookup cap, or emits unparseable JSON
    // on a phone with a QRTR VOICE server, Decline must NOT cache a non-QRTR binding and
    // must NEVER fall through to generic `mmcli --hangup`. Instead it returns retryable
    // `call_decline_failed`, keeps `RingingIn`, publishes nothing, and succeeds over QMI
    // once `mmcli -J -m 0` answers normally on retry.
    for mode in ["error", "stall", "bad_json"] {
        let dir = TestTempDir::new(&format!("calls-qmi-1289-lookup-{mode}"));
        let mode_file = dir.path().join("detail-mode.txt");
        let hangup_flag = dir.path().join("mm-terminated");
        std::fs::write(&mode_file, "ok_no_ports").unwrap();

        let script = dir.path().join("mmcli");
        let body = format!(
            r#"#!/bin/sh
case "$*" in
  "-J -L") echo '{{"modem-list":["/org/freedesktop/ModemManager1/Modem/0"]}}' ;;
  "-J -m 0")
    m=$(cat "{mode_path}")
    case "$m" in
      ok_no_ports)
        echo '{{"modem":{{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{{"manufacturer":"QUALCOMM","model":"SDM845","state":"registered","own-numbers":["+14155550100"]}},"voice":{{"call":["/org/freedesktop/ModemManager1/Call/7"]}}}}}}'
        ;;
      error)
        echo "error: modem busy" >&2
        exit 1
        ;;
      stall)
        sleep 1
        echo '{{"modem":{{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{{"manufacturer":"QUALCOMM","model":"SDM845","state":"registered","own-numbers":["+14155550100"],"ports":["qrtr0 (qmi)"]}},"voice":{{"call":["/org/freedesktop/ModemManager1/Call/7"]}}}}}}'
        ;;
      bad_json)
        echo '{{not valid json'
        ;;
      ok_qrtr)
        echo '{{"modem":{{"dbus-path":"/org/freedesktop/ModemManager1/Modem/0","generic":{{"manufacturer":"QUALCOMM","model":"SDM845","state":"registered","own-numbers":["+14155550100"],"ports":["qrtr0 (qmi)"]}},"voice":{{"call":["/org/freedesktop/ModemManager1/Call/7"]}}}}}}'
        ;;
    esac
    ;;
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
"#,
            mode_path = mode_file.display(),
            flag_path = hangup_flag.display(),
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let qmi = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
        let svc = CallService::with_parts(
            dir.path().to_path_buf(),
            Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
                script.display().to_string(),
                Duration::from_secs(5),
                qmi.clone(),
            )),
            Arc::new(LoopbackCallBridge::new()),
        );
        // Initial watch sees no port metadata so no binding is cached yet.
        svc.watch_modem().await;
        let ringing = svc.reconcile(12 * 60).await.unwrap().remove(0);
        let _ = svc.take_unpublished();

        // Trigger the failure/stall/bad_json mode on the lookup inside Decline.
        std::fs::write(&mode_file, mode).unwrap();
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
            matches!(
                &err,
                crate::error::DaemonError::RelayTransport {
                    code,
                    retryable: true,
                    ..
                } if code == "call_decline_failed"
            ),
            "mode={mode}: expected retryable call_decline_failed, got: {err:?}"
        );
        assert!(
            !hangup_flag.exists(),
            "mode={mode}: mmcli --hangup must NEVER run when port lookup fails/stalls/corrupts"
        );
        assert_eq!(
            qmi.total_sent(EP_MODEM0),
            0,
            "mode={mode}: no QRTR packets should be sent without a proven qrtr node"
        );
        assert_eq!(
            svc.open_call(&ringing.call_id).unwrap().state,
            CallState::RingingIn,
            "mode={mode}: call must remain RingingIn so the ringing card stays"
        );
        assert!(
            svc.take_unpublished().is_empty(),
            "mode={mode}: nothing should be published on lookup failure"
        );

        // Once ModemManager answers normally with `qrtr0 (qmi)`, retry MUST succeed via QMI
        // (proving the failed/bad_json lookup was never cached as NonQrtr).
        std::fs::write(&mode_file, "ok_qrtr").unwrap();
        let declined = svc
            .decline(
                &ringing.call_id,
                CallActor::Person {
                    client: "phone".into(),
                },
            )
            .await
            .unwrap_or_else(|e| panic!("mode={mode}: retry after recovery should succeed: {e:?}"));
        assert_eq!(
            declined.state,
            CallState::Ended {
                reason: CallEndReason::Declined
            }
        );
        // Recovery MUST route through QMI VOICE (baseband reaches END 0x09) rather than the
        // generic ModemManager fallback; post-QMI MM D-Bus sync may still run `--hangup` after
        // QMI 0x002F confirms baseband release.
        assert_eq!(
            qmi.sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS)
                .len(),
            1,
            "mode={mode}: recovery decline must send QMI VOICE_MANAGE_CALLS UDUB"
        );
        assert_eq!(
            qmi.with_server_mut(EP_MODEM0, |s| s.calls[0].state),
            0x09,
            "mode={mode}: baseband call must be END (0x09)"
        );
    }
}

/// "accept" ends with the phone service's own time-out, after `also`.
fn accept_times_out(script: &str, also: &str) {
    let hang_up = "  \"-m 0 -o 7 --hangup\")";
    let program = std::fs::read_to_string(script).unwrap();
    assert!(program.contains(hang_up));
    let accept = format!(
        "  \"-m 0 -o 7 --accept\") {also}; echo 'error: Timeout was reached' >&2; exit 1 ;;\n{hang_up}"
    );
    std::fs::write(script, program.replacen(hang_up, &accept, 1)).unwrap();
}

/// The agent takes a call and the modem never says whether it accepted it. It still rings: only the network's own
/// reject ends it. ModemManager's hang-up would call it "terminated" while the caller hears it ring on.
#[tokio::test]
async fn row_1904_a_call_that_still_rings_is_rejected_on_the_network_before_the_audio_comes_back() {
    let dir = TestTempDir::new("calls-qmi-1904-unaccepted");
    let hung_up = dir.path().join("mm-terminated");
    let script = write_fake_mmcli(dir.path(), Some(r#"["qrtr0 (qmi)"]"#), Some(&hung_up));
    accept_times_out(&script, "true");
    let qmi = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    let service = CallService::with_parts(
        dir.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script,
            Duration::from_secs(2),
            qmi.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    service.watch_modem().await;
    service.reconcile(12 * 60).await.unwrap();

    let error = service
        .answer_call("0", "7", CallAudioUse::KernelVoice)
        .await
        .expect_err("no answer to accept");
    assert!(
        matches!(&error, crate::error::DaemonError::RelayTransport { code, .. } if code == super::ACCEPT_NOT_CONFIRMED),
        "got {error:?}"
    );
    assert_eq!(
        qmi.sent_packets(EP_MODEM0, QMI_VOICE_MSG_MANAGE_CALLS)
            .len(),
        1,
        "rejected on the network"
    );
    assert!(
        qmi.with_server_mut(EP_MODEM0, |server| server
            .calls
            .iter()
            .all(|call| call.state != 0x02)),
        "the caller no longer hears it ring"
    );
    assert!(service.active_calls().is_empty(), "the audio is given back");
}

/// ModemManager is silent and the call is connected: the modem has nothing that rings, which does not mean that the
/// call is over. The audio, and with it the cut microphone, stays.
#[tokio::test]
async fn row_1904_nothing_that_rings_is_no_proof_that_the_call_is_over() {
    let dir = TestTempDir::new("calls-qmi-1904-connected");
    let script = write_fake_mmcli(dir.path(), Some(r#"["qrtr0 (qmi)"]"#), None);
    let qmi = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    let service = CallService::with_parts(
        dir.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script.clone(),
            Duration::from_secs(2),
            qmi.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    service.watch_modem().await;
    service.reconcile(12 * 60).await.unwrap();
    qmi.with_server_mut(EP_MODEM0, |server| server.calls[0].state = 0x03);
    std::fs::write(&script, "#!/bin/sh\nexec sleep 30\n").unwrap();

    service
        .answer_call("0", "7", CallAudioUse::KernelVoice)
        .await
        .expect_err("ModemManager is silent");

    let held = service.active_calls();
    assert_eq!(held.len(), 1);
    assert!(held[0].unaccepted && held[0].bridge.is_some());
}

/// The call is connected and ModemManager needs 400 ms for each look, longer than the short look before a reject: the
/// call is hung up all the same.
#[tokio::test]
async fn row_1904_a_connected_call_is_hung_up_while_the_phone_service_is_slow() {
    let dir = TestTempDir::new("calls-qmi-1904-slow");
    let (hung_up, accepted) = (
        dir.path().join("mm-terminated"),
        dir.path().join("accepted"),
    );
    let script = write_fake_mmcli(dir.path(), Some(r#"["qrtr0 (qmi)"]"#), Some(&hung_up));
    accept_times_out(&script, &format!("touch '{}'", accepted.display()));
    let look = "  \"-J -m 0 -o 7\")\n";
    let program = std::fs::read_to_string(&script).unwrap();
    assert!(program.contains(look));
    let slow = format!(
        "{look}    if [ -f '{accepted}' ]; then\n      sleep 0.4\n      [ -f '{hung_up}' ] || {{ echo '{active}'; exit 0; }}\n    fi\n",
        accepted = accepted.display(),
        hung_up = hung_up.display(),
        active = r#"{"call":{"dbus-path":"/org/freedesktop/ModemManager1/Call/7","properties":{"number":"+14155550199","direction":"incoming","state":"active","state-reason":"accepted","multiparty":"no","audio-port":"--"}}}"#,
    );
    std::fs::write(&script, program.replacen(look, &slow, 1)).unwrap();
    let qmi = FakeQmiVoice::single(vec![SimCall::cs_incoming(3, "+14155550199")]);
    let service = CallService::with_parts(
        dir.path().to_path_buf(),
        Arc::new(MmcliModemBackend::with_binary_and_qmi_voice(
            script,
            Duration::from_secs(2),
            qmi.clone(),
        )),
        Arc::new(LoopbackCallBridge::new()),
    );
    service.watch_modem().await;
    service.reconcile(12 * 60).await.unwrap();
    qmi.with_server_mut(EP_MODEM0, |server| server.calls[0].state = 0x03);

    service
        .answer_call("0", "7", CallAudioUse::KernelVoice)
        .await
        .expect_err("no answer to accept");

    assert!(hung_up.exists(), "the connected call is hung up");
    assert!(service.active_calls().is_empty(), "the audio is given back");
}

#[test]
fn row_2542_parse_all_call_status_indication_preserves_call_end_reason_tlv() {
    use super::qmi_voice::{
        parse_all_call_status_indication, QmiVoiceCallEndReason, QmiVoiceCallState,
        QmiVoiceDirection, QMI_VOICE_MSG_ALL_CALL_STATUS_IND,
        QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_END_REASON, QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_INFO,
        QMI_VOICE_TLV_ALL_CALL_STATUS_REMOTE_PARTY_NUMBER,
    };

    let build_ind = |tlvs: &[(u8, &[u8])]| -> Vec<u8> {
        let mut body = Vec::new();
        for (tag, val) in tlvs {
            body.push(*tag);
            body.extend_from_slice(&(val.len() as u16).to_le_bytes());
            body.extend_from_slice(val);
        }
        let mut pkt = Vec::with_capacity(7 + body.len());
        pkt.push(0x04); // QMI Indication
        pkt.extend_from_slice(&0u16.to_le_bytes());
        pkt.extend_from_slice(&QMI_VOICE_MSG_ALL_CALL_STATUS_IND.to_le_bytes());
        pkt.extend_from_slice(&(body.len() as u16).to_le_bytes());
        pkt.extend_from_slice(&body);
        pkt
    };

    // Call id 2, state=End (0x09), call_type=0x00, direction=MO (0x01), mode=0x02, mpty=0, als=0
    let call_info = [1u8, 2, 0x09, 0x00, 0x01, 0x02, 0x00, 0x00];
    let num = b"+358401234567";
    let mut remote_num = vec![1u8, 2, 0x00, num.len() as u8];
    remote_num.extend_from_slice(num);
    // TLV 0x14: count=1, call_id=2, reason=NO_FUNDS (105 = 0x0069 LE)
    let mut end_reason_tlv = vec![1u8, 2];
    end_reason_tlv.extend_from_slice(&QmiVoiceCallEndReason::NO_FUNDS.code().to_le_bytes());

    let pkt = build_ind(&[
        (QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_INFO, &call_info),
        (
            QMI_VOICE_TLV_ALL_CALL_STATUS_REMOTE_PARTY_NUMBER,
            &remote_num,
        ),
        (
            QMI_VOICE_TLV_ALL_CALL_STATUS_CALL_END_REASON,
            &end_reason_tlv,
        ),
    ]);
    let parsed = parse_all_call_status_indication(&pkt).expect("valid ALL_CALL_STATUS_IND");
    assert_eq!(parsed.calls.len(), 1);
    assert_eq!(parsed.calls[0].id, 2);
    assert_eq!(parsed.calls[0].state, QmiVoiceCallState::End);
    assert_eq!(parsed.calls[0].direction, QmiVoiceDirection::Mo);
    assert_eq!(parsed.calls[0].number.as_deref(), Some("+358401234567"));
    assert_eq!(
        parsed.calls[0].end_reason,
        Some(QmiVoiceCallEndReason::NO_FUNDS)
    );
    assert_eq!(
        parsed.end_reasons,
        vec![(2, QmiVoiceCallEndReason::NO_FUNDS)]
    );

    use crate::local::CallEndCause;

    // Credit / barring / network rejection reasons -> CreditOrBarred.
    for credit_reason in [
        QmiVoiceCallEndReason::NO_FUNDS,
        QmiVoiceCallEndReason::OPERATOR_DETERMINED_BARRING,
        QmiVoiceCallEndReason::CALL_BARRED,
        QmiVoiceCallEndReason::REJECTED_BY_NETWORK,
        QmiVoiceCallEndReason::NETWORK_END,
        QmiVoiceCallEndReason::ACM_LIMIT_EXCEEDED,
        QmiVoiceCallEndReason::SIP_403_FORBIDDEN,
    ] {
        assert_eq!(
            credit_reason.outgoing_pre_answer_cause(),
            Some(CallEndCause::CreditOrBarred),
            "{credit_reason:?}"
        );
    }

    // Busy and user-declined reasons MUST NOT claim operator termination or SIM credit.
    assert_eq!(
        QmiVoiceCallEndReason::USER_BUSY.outgoing_pre_answer_cause(),
        Some(CallEndCause::Busy)
    );
    for declined_reason in [
        QmiVoiceCallEndReason::REJECTED_BY_USER,
        QmiVoiceCallEndReason::CALL_REJECTED,
        QmiVoiceCallEndReason::INCOMING_REJECTED,
    ] {
        assert_eq!(
            declined_reason.outgoing_pre_answer_cause(),
            Some(CallEndCause::Declined),
            "{declined_reason:?}"
        );
    }

    // Non-credit network failures -> Network (never credit).
    for net_reason in [
        QmiVoiceCallEndReason::NO_SERVICE,
        QmiVoiceCallEndReason::TEMPORARY_FAILURE,
        QmiVoiceCallEndReason::UNASSIGNED_NUMBER,
        QmiVoiceCallEndReason::OFFLINE,
    ] {
        assert_eq!(
            net_reason.outgoing_pre_answer_cause(),
            Some(CallEndCause::Network),
            "{net_reason:?}"
        );
    }

    assert!(QmiVoiceCallEndReason::NO_USER_RESPONDING.is_no_answer());
    assert!(QmiVoiceCallEndReason::USER_ALERTING_NO_ANSWER.is_no_answer());
    assert_eq!(
        QmiVoiceCallEndReason::NO_USER_RESPONDING.outgoing_pre_answer_cause(),
        Some(CallEndCause::NoAnswer)
    );
    assert_eq!(
        QmiVoiceCallEndReason::NORMAL_CALL_CLEARING.outgoing_pre_answer_cause(),
        None
    );
}

#[tokio::test]
async fn row_2542_qmi_listener_rearms_when_late_modem_becomes_available() {
    use super::modem::ModemCallState;
    use super::qmi_voice::{
        follow_qmi_voice_with_rearm, QmiCallEndRecord, QmiListenerOutcome, QmiVoiceCallEndReason,
        QmiVoiceDirection,
    };
    use super::watcher::{ModemCallStateChanged, ModemCallStateReason};
    use crate::local::CallModemState;

    let dir = TestTempDir::new("qmi-late-modem-rearm");
    let service = CallService::with_test_modem(dir.path().to_path_buf());
    let (modem, _bridge) = service.test_parts();

    // Startup before the modem / voice endpoint is registered.
    modem.simulate_unanswered_lists(1);
    assert_eq!(service.watch_modem().await, CallModemState::NoModem);

    let attempts = Arc::new(AtomicUsize::new(0));
    let first_attempt_done = Arc::new(tokio::sync::Notify::new());
    let second_attempt_delivered = Arc::new(tokio::sync::Notify::new());

    let svc = service.clone();
    let attempts_task = attempts.clone();
    let first_done = first_attempt_done.clone();
    let second_done = second_attempt_delivered.clone();
    let listener = tokio::spawn(async move {
        follow_qmi_voice_with_rearm(svc.modem_ready(), move || {
            let attempt = attempts_task.fetch_add(1, Ordering::SeqCst) + 1;
            let svc_run = svc.clone();
            let first = first_done.clone();
            let second = second_done.clone();
            async move {
                if attempt == 1 {
                    // Voice endpoint not registered yet at kernel startup.
                    first.notify_one();
                    return QmiListenerOutcome::RetryOnModemAvailable;
                }
                // After modem recovery, QMI listener discovers the voice service and receives NO_FUNDS.
                svc_run.record_qmi_call_end_reason(QmiCallEndRecord {
                    qmi_call_id: 4,
                    direction: QmiVoiceDirection::Mo,
                    number: Some("+358405551234".into()),
                    end_reason: QmiVoiceCallEndReason::NO_FUNDS,
                    observed_at_ms: crate::session::unix_epoch_ms(),
                });
                second.notify_one();
                std::future::pending::<QmiListenerOutcome>().await
            }
        })
        .await;
    });

    tokio::time::timeout(Duration::from_secs(5), first_attempt_done.notified())
        .await
        .expect("initial QMI discovery attempted");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "must wait for modem availability instead of spinning"
    );

    // Late modem appears and ModemManager recovery discovers it.
    assert!(matches!(
        service.watch_modem().await,
        CallModemState::Watching { .. }
    ));

    tokio::time::timeout(Duration::from_secs(5), second_attempt_delivered.notified())
        .await
        .expect("QMI listener must re-arm when modem becomes available");
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    // Verify a subsequent ringing outgoing call ended with generic MM `terminated` uses the QMI NO_FUNDS reason.
    let placed = service
        .place(
            "+358405551234",
            CallActor::Person {
                client: "phone".into(),
            },
        )
        .await
        .expect("place call");
    let (_, modem_call_id) = service.modem_identity(&placed.call_id).expect("identity");
    modem
        .set_call_state("0", &modem_call_id, ModemCallState::RingingOut)
        .unwrap();
    let ringing = service.reconcile(12 * 60).await.unwrap();
    assert_eq!(ringing.len(), 1);
    assert_eq!(ringing[0].state, CallState::RingingOut);
    service.record_modem_state_changed(ModemCallStateChanged {
        call_id: modem_call_id.clone(),
        old_state: Some(ModemCallState::RingingOut),
        new_state: ModemCallState::Terminated,
        reason: ModemCallStateReason::Terminated,
    });
    modem.remote_hangup("0", &modem_call_id).unwrap();
    let ended = service.reconcile(12 * 60).await.unwrap();
    listener.abort();

    assert_eq!(ended.len(), 1);
    assert_eq!(
        ended[0].state,
        CallState::Ended {
            reason: CallEndReason::Dropped
        }
    );
}

#[tokio::test]
async fn row_2542_qmi_listener_stops_without_spinning_when_qrtr_unsupported() {
    use super::qmi_voice::{follow_qmi_voice_with_rearm, QmiListenerOutcome};

    let (tx, rx) = tokio::sync::watch::channel(0u64);
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_task = attempts.clone();
    tokio::time::timeout(
        Duration::from_secs(5),
        follow_qmi_voice_with_rearm(rx, move || {
            attempts_task.fetch_add(1, Ordering::SeqCst);
            async { QmiListenerOutcome::Unsupported }
        }),
    )
    .await
    .expect("unsupported QRTR must exit immediately without waiting");
    let _ = tx.send(1);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
}
