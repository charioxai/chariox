// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Device service v1 end to end: the kernel's manifest loader and every service client against the fake pack
//! (`chariox-device-interface`'s `fake` module) over real Unix sockets.

use super::wire::fake::{FakePack, RunningFakePack};
use super::wire::services::{audio, display, power};
use super::*;
use crate::calls::{
    CallAudioBridge, CallAudioUse, CallPolicy, CallService, CallTelephony, InboundCallMode,
    IncomingCallOutcome, MachineCallParts, ModemBackend, ModemCallState,
};
use crate::messages::sms_backend::{SmsSendHandover, SmsSignal};
use std::time::Duration;

/// Fields drop in order: the servers stop before their socket directory goes.
struct Pack {
    running: RunningFakePack,
    _dir: tempfile::TempDir,
}

impl Pack {
    fn new(services: &[Service]) -> Self {
        let dir = tempfile::tempdir().expect("socket dir");
        let running = FakePack::serving(services)
            .listen(dir.path())
            .expect("fake pack listens");
        Self { running, _dir: dir }
    }

    fn all() -> Self {
        Self::new(&Service::ALL)
    }

    fn fake(&self) -> &FakePack {
        &self.running.pack
    }

    fn registry(&self) -> DeviceRegistry {
        DeviceRegistry::empty().with_manifest(self.running.manifest.clone())
    }

    fn client(&self, service: Service) -> PackClient {
        PackClient::new(
            service,
            self.registry().socket(service).expect("declared socket"),
        )
        .with_limit(Duration::from_secs(5))
    }
}

/// Runs an async socket test on its own runtime, bounded twice: a watchdog ends the process with the test's name
/// and its last step if the test hangs, and the runtime's blocking threads get 10 s to finish at the end.
fn run_bounded<F: std::future::Future<Output = ()>>(name: &'static str, test: F) {
    let (done, finished) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if finished.recv_timeout(Duration::from_secs(120)).is_err() {
            eprintln!("device_interface test `{name}` hung for 120 s; ending the test process");
            std::process::abort();
        }
    });
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(test);
    eprintln!("device_interface test `{name}`: body done");
    runtime.shutdown_timeout(Duration::from_secs(10));
    eprintln!("device_interface test `{name}`: runtime down");
    let _ = done.send(());
}

/// One step of an async test, bounded: a hang fails the test and names the step.
async fn step<T>(name: &str, work: impl std::future::Future<Output = T>) -> T {
    eprintln!("device_interface test step: {name}");
    tokio::time::timeout(Duration::from_secs(30), work)
        .await
        .unwrap_or_else(|_| panic!("step `{name}` did not finish within 30 s"))
}

fn write(dir: &std::path::Path, name: &str, body: &str) {
    std::fs::write(dir.join(name), body).expect("write manifest");
}

#[test]
fn the_loader_takes_valid_manifests_in_name_order_and_reports_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "10-phone.json",
        r#"{"pack":"phone","version":"1","services":{"audio":"/run/phone/audio.sock",
            "telephony":"builtin:modemmanager"},"data":{"camera":{"flash_leds":["white:flash"]}}}"#,
    );
    write(
        dir.path(),
        "20-extra.json",
        r#"{"pack":"extra","version":"2","services":{"audio":"/run/extra/audio.sock",
            "sensors":"/run/extra/sensors.sock"}}"#,
    );
    write(dir.path(), "30-broken.json", "{not json");
    write(
        dir.path(),
        "40-future.json",
        r#"{"pack":"future","version":"1","protocol":2}"#,
    );
    write(dir.path(), "notes.txt", "not a manifest");
    let registry = DeviceRegistry::load(dir.path());
    assert_eq!(registry.manifests().len(), 2);
    assert_eq!(registry.refused().len(), 2, "{:?}", registry.refused());
    // The first file wins a service both declare.
    assert_eq!(
        registry.socket(Service::Audio),
        Some(std::path::Path::new("/run/phone/audio.sock"))
    );
    assert_eq!(
        registry.provider(Service::Sensors),
        Provider::Pack {
            pack: "extra".into(),
            source: ServiceSource::Socket("/run/extra/sensors.sock".into()),
        }
    );
    assert_eq!(registry.builtin(Service::Telephony), Some("modemmanager"));
    assert_eq!(registry.provider(Service::Lock), Provider::Generic);
    let leds: Option<Vec<String>> = registry.data_value(Service::Camera, "flash_leds");
    assert_eq!(leds, Some(vec!["white:flash".to_string()]));
    let summary = registry.summary();
    assert_eq!(summary["conflicts"][0]["kept"], "phone");
    assert_eq!(summary["services"]["lock"], "generic");
}

#[test]
fn telephony_detection_follows_the_packs_and_keeps_the_old_rule_without_any() {
    let none = DeviceRegistry::load(std::path::Path::new("/nonexistent/chariox-devices"));
    assert_eq!(none.telephony(), TelephonyDetection::Unmanaged);
    assert!(matches!(
        MachineCallParts::for_devices(&none).telephony,
        CallTelephony::ModemManager { guess: true }
    ));

    let display_only = Pack::new(&[Service::Display]).registry();
    assert_eq!(display_only.telephony(), TelephonyDetection::NotDeclared);
    assert!(matches!(
        MachineCallParts::for_devices(&display_only).telephony,
        CallTelephony::None
    ));

    let manifest = Manifest::parse(
        br#"{"pack":"p","version":"1","services":{"telephony":"builtin:modemmanager"}}"#,
    )
    .unwrap();
    let builtin = DeviceRegistry::empty().with_manifest(manifest);
    assert!(matches!(
        MachineCallParts::for_devices(&builtin).telephony,
        CallTelephony::ModemManager { guess: false }
    ));

    let pack = Pack::all();
    assert!(matches!(
        MachineCallParts::for_devices(&pack.registry()).telephony,
        CallTelephony::Pack(_)
    ));
}

#[test]
fn without_a_pack_the_call_audio_is_generic_and_gives_the_kernel_no_streams() {
    let parts = MachineCallParts::for_devices(&DeviceRegistry::empty());
    // The generic bridge refuses a kernel voice before it touches anything on the machine.
    let refused = parts
        .bridge
        .start_bridge("1", CallAudioUse::KernelVoice)
        .unwrap_err();
    assert!(refused.to_string().contains("only a person"), "{refused}");
}

#[test]
fn the_reference_phone_manifest_carries_the_values_the_kernel_had_built_in() {
    let manifest = Manifest::parse(include_bytes!(
        "../../../../../packages/device-interface/fixtures/reference-phone.json"
    ))
    .expect("the OnePlus 6 manifest parses");
    let registry = DeviceRegistry::empty().with_manifest(manifest);
    assert_eq!(registry.builtin(Service::Audio), Some(builtin::QCOM_Q6_DSP));
    assert_eq!(
        registry.telephony(),
        TelephonyDetection::Declared(ServiceSource::Builtin(builtin::MODEMMANAGER.into()))
    );
    assert_eq!(
        registry.telephony_health_file(),
        Some("/run/chariox/modem-health.json".into())
    );
    let profile: crate::calls::DspProfile = registry
        .data_value(Service::Audio, "q6_dsp")
        .expect("q6 profile");
    assert_eq!(profile, crate::calls::DspProfile::default());
    let names: crate::calls::speaker_profile::VoiceCallProfiles = registry
        .data_value(Service::Audio, "voice_call_profiles")
        .expect("profile names");
    assert_eq!(names.earpiece, "Voice Call (Earpiece, Mic)");
    let panel: display::Panel = registry
        .data_value(Service::Display, "panel")
        .expect("panel");
    let ratio = panel.wing_ratio().expect("notch");
    assert!((ratio - 357.0 / 1080.0).abs() < 1e-9, "{ratio}");
    let shown = registry
        .display(std::path::PathBuf::from("/nonexistent"))
        .panel()
        .unwrap();
    assert_eq!(shown, Some(panel));
}

#[test]
fn every_service_answers_hello_with_v1_and_its_methods() {
    let pack = Pack::all();
    for service in Service::ALL {
        let hello = pack.client(service).hello().expect("hello");
        assert_eq!(hello.protocol, 1, "{service}");
        assert_eq!(hello.service, service.as_str());
        for method in wire::services::methods(service) {
            assert!(
                hello.capabilities.iter().any(|name| name == method),
                "{service}: {method}"
            );
        }
    }
}

#[test]
fn a_missing_pack_is_unreachable_and_an_unserved_method_is_unsupported() {
    let pack = Pack::new(&[Service::Sensors]);
    let error = pack
        .client(Service::Sensors)
        .call_value("ambient_light", serde_json::Value::Null)
        .unwrap_err();
    assert!(
        matches!(&error, crate::error::DaemonError::RelayTransport { code, retryable: false, .. }
            if code == "device_sensors_unsupported"),
        "{error:?}"
    );
    let gone = PackClient::new(
        Service::Lock,
        std::path::Path::new("/nonexistent/chariox/lock.sock"),
    );
    let error = gone.hello().unwrap_err();
    assert!(
        matches!(&error, crate::error::DaemonError::RelayTransport { code, retryable: true, .. }
            if code == "device_lock_unreachable"),
        "{error:?}"
    );
}

#[test]
fn telephony_over_the_socket_places_answers_and_ends_calls() {
    run_bounded(
        "telephony_over_the_socket_places_answers_and_ends_calls",
        async {
            let pack = Pack::all();
            let backend = SocketModemBackend::new(pack.client(Service::Telephony));
            let modems = backend.list_modems().await.unwrap();
            assert_eq!(modems.len(), 1);
            assert!(modems[0].voice_capable);
            assert_eq!(modems[0].state, "registered");
            let placed = backend
                .create_and_start_call("0", "+15550001111")
                .await
                .unwrap();
            assert_eq!(placed.state, ModemCallState::Dialing);
            let incoming = pack.fake().ring_in("+15550002222");
            let calls = backend.list_calls("0").await.unwrap();
            assert_eq!(calls.len(), 2);
            let accepted = backend.accept_call("0", &incoming).await.unwrap();
            assert_eq!(accepted.state, ModemCallState::Active);
            backend.send_dtmf("0", &incoming, "12#").await.unwrap();
            assert!(backend.send_dtmf("0", &incoming, "x").await.is_err());
            backend.hangup_call("0", &incoming).await.unwrap();
            backend.hangup_call("0", &placed.id).await.unwrap();
            assert!(backend.list_calls("0").await.unwrap().is_empty());
            assert_eq!(
                pack.fake().state().dtmf,
                [(incoming.clone(), "12#".to_string())]
            );
        },
    );
}

#[test]
fn telephony_events_reach_the_kernel() {
    let pack = Pack::all();
    let events = pack.client(Service::Telephony).subscribe().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for event in events {
            if tx.send(event.event).is_err() {
                return;
            }
        }
    });
    pack.fake().ring_in("+15550003333");
    let event = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(event, wire::services::telephony::EVENT_CALLS);
}

#[test]
fn a_call_service_on_a_pack_answers_bridges_and_hangs_up() {
    run_bounded(
        "a_call_service_on_a_pack_answers_bridges_and_hangs_up",
        async {
            let pack = Pack::all();
            let dir = tempfile::tempdir().unwrap();
            let service = CallService::with_parts(
                dir.path().to_path_buf(),
                std::sync::Arc::new(SocketModemBackend::new(pack.client(Service::Telephony))),
                std::sync::Arc::new(SocketCallAudioBridge::new(pack.client(Service::Audio))),
            );
            service
                .update_policy(CallPolicy {
                    inbound_mode: InboundCallMode::AutoAnswerAllowed,
                    allowed_numbers: vec!["+1 (415) 555-0101".to_string()],
                    ..CallPolicy::default()
                })
                .unwrap();
            let incoming = pack.fake().ring_in("+14155550101");
            let outcome = step(
                "handle the incoming call",
                service.handle_incoming_call("0", &incoming, 10 * 60),
            )
            .await
            .unwrap();
            let IncomingCallOutcome::Answered { call, bridge } = outcome else {
                panic!("expected an answered call, got {outcome:?}");
            };
            assert_eq!(call.state, ModemCallState::Active);
            assert_eq!(bridge.playback_target, format!("fake:playback/{incoming}"));
            assert_eq!(
                bridge.call_audio_mode,
                crate::calls::CallAudioModeState::Call
            );
            step("keypad tones", service.send_dtmf("0", &incoming, "5"))
                .await
                .unwrap();
            step("hang up", service.hangup_call("0", &incoming))
                .await
                .unwrap();
            let state = pack.fake().state();
            assert!(state.calls.is_empty());
            assert_eq!(
                state.audio_log,
                [format!("start {incoming}"), format!("stop {incoming}")]
            );
            drop(state);
        },
    );
}

#[test]
fn call_audio_over_the_socket_routes_hands_over_and_plays_feedback() {
    let pack = Pack::all();
    let bridge = SocketCallAudioBridge::new(pack.client(Service::Audio));
    let handle = bridge.start_bridge("7", CallAudioUse::Person).unwrap();
    assert_eq!(handle.capture_source, "fake:capture/7");
    assert_eq!(handle.sample_rate_hz, 16_000);
    // A second start for the same call is busy.
    assert!(bridge.start_bridge("7", CallAudioUse::Person).is_err());
    bridge.set_audio_route("7", true, true).unwrap();
    assert_eq!(
        bridge.audio_route("7"),
        Some(crate::local::CallAudioRoute {
            muted: true,
            speaker: true
        })
    );
    bridge.hand_to_kernel_voice("7").unwrap();
    bridge.hand_to_person("7").unwrap();
    // The fake names no ALSA PCMs, so the kernel opens no streams of its own.
    let refused = bridge.open_streams(&handle).err().unwrap();
    assert!(refused.to_string().contains("only a person"), "{refused}");
    bridge
        .feedback("phone-incoming-call", audio::Urgency::Critical)
        .unwrap();
    bridge.stop_bridge("7").unwrap();
    assert_eq!(bridge.audio_route("7"), None);
    let state = pack.fake().state();
    assert_eq!(
        state.audio_log,
        [
            "start 7",
            "hand_to_kernel_voice 7",
            "hand_to_person 7",
            "stop 7"
        ]
    );
    assert_eq!(state.feedback[0].event, "phone-incoming-call");
}

#[test]
fn sms_over_the_socket_sends_lists_deletes_and_delivers_new_texts() {
    run_bounded(
        "sms_over_the_socket_sends_lists_deletes_and_delivers_new_texts",
        async {
            let pack = Pack::all();
            let backend = crate::messages::sms_backend::sms_backend_for(&pack.registry());
            assert!(backend.sms_capable_hint());
            assert!(backend.status().await.unwrap().sms_capable);
            let outcome = backend
                .send_sms("+15550004444", "hello", Some(Box::new(|_| {})))
                .await
                .unwrap();
            let SmsSendHandover::Sent { modem_sms_path } = outcome else {
                panic!("expected SmsSendHandover::Sent, got Uncertain");
            };
            assert_eq!(modem_sms_path, "out/1");
            let mut incoming = backend.subscribe().await.unwrap().unwrap();
            pack.fake().receive_sms("+15550005555", "hi there");
            let received = tokio::time::timeout(Duration::from_secs(5), incoming.recv())
                .await
                .unwrap()
                .unwrap();
            let SmsSignal::Received(received) = received else {
                panic!("a text, not {received:?}");
            };
            assert_eq!(received.text, "hi there");
            let listed = backend.list_received().await.unwrap();
            assert_eq!(listed.len(), 1);
            backend.delete_sms(&listed[0].dbus_path).await.unwrap();
            assert!(backend.list_received().await.unwrap().is_empty());
            assert_eq!(pack.fake().state().sent[0].text, "hello");

            for capable in [false, true] {
                pack.fake().set_sms_capable(capable);
                let told = tokio::time::timeout(Duration::from_secs(5), incoming.recv()).await;
                assert_eq!(told.unwrap(), Some(SmsSignal::Modem));
                assert_eq!(backend.status().await.unwrap().sms_capable, capable);
            }
        },
    );
}

#[test]
fn sms_without_a_time_came_now_only_when_it_arrives() {
    run_bounded("sms_without_a_time_came_now_only_when_it_arrives", async {
        let pack = Pack::all();
        let backend = crate::messages::sms_backend::sms_backend_for(&pack.registry());
        let mut incoming = backend.subscribe().await.unwrap().unwrap();
        let before = crate::session::unix_epoch_ms();
        pack.fake().receive_sms_at("+15550005555", "hi there", 0);
        let signal = tokio::time::timeout(Duration::from_secs(5), incoming.recv())
            .await
            .unwrap()
            .unwrap();
        let SmsSignal::Received(received) = signal else {
            panic!("expected the text")
        };
        assert!((before..=crate::session::unix_epoch_ms()).contains(&received.timestamp_ms));
        let listed = backend.list_received().await.unwrap();
        assert_eq!(listed[0].timestamp_ms, 0);
    });
}

#[test]
fn sensors_power_display_and_lock_over_the_socket() {
    let pack = Pack::all();
    let registry = pack.registry();
    let sensors = registry.sensors();
    assert!(!sensors.proximity().unwrap().near);
    pack.fake().set_proximity(true);
    assert!(sensors.proximity().unwrap().near);

    let power = registry.power(std::path::PathBuf::from("/nonexistent"));
    let battery = power.battery().unwrap();
    assert_eq!(battery.percent, Some(80));
    assert_eq!(battery.charging, power::Charging::Discharging);
    power.boost("touch", 300).unwrap();
    assert_eq!(pack.fake().state().boosts[0].millis, 300);

    let display = registry.display(std::path::PathBuf::from("/nonexistent"));
    assert_eq!(display.panel().unwrap(), Some(wire::fake::fake_panel()));
    assert_eq!(display.backlight().unwrap().percent, 50);

    let lock = registry.lock(None);
    assert!(lock.events().is_some());
    assert!(lock.watched_file().is_none());
    assert!(!lock.screen().unwrap().blanked);
    let events = lock.events().unwrap().subscribe().unwrap();
    pack.fake().set_blanked(true);
    assert!(lock.screen().unwrap().blanked);
    let event = events.into_iter().next().unwrap();
    assert_eq!(event.event, wire::services::lock::EVENT_SCREEN);
    assert_eq!(event.data["blanked"], true);
}

#[test]
fn the_generic_parts_read_sysfs_and_the_kiosk_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let supply = dir.path().join("power_supply/battery");
    std::fs::create_dir_all(&supply).unwrap();
    std::fs::write(supply.join("type"), "Battery\n").unwrap();
    std::fs::write(supply.join("capacity"), "64\n").unwrap();
    std::fs::write(supply.join("status"), "Charging\n").unwrap();
    let generic = DeviceRegistry::empty();
    let battery = generic
        .power(dir.path().join("power_supply"))
        .battery()
        .unwrap();
    assert_eq!(battery.percent, Some(64));
    assert_eq!(battery.charging, power::Charging::Charging);
    assert!(generic
        .power(dir.path().join("power_supply"))
        .boost("touch", 10)
        .is_err());

    let backlight = dir.path().join("backlight/panel0");
    std::fs::create_dir_all(&backlight).unwrap();
    std::fs::write(backlight.join("brightness"), "128\n").unwrap();
    std::fs::write(backlight.join("max_brightness"), "255\n").unwrap();
    let display = generic.display(dir.path().join("backlight"));
    assert_eq!(display.backlight().unwrap().percent, 50);
    assert_eq!(display.panel().unwrap(), None);

    assert!(generic.sensors().proximity().is_err());

    let runtime = dir.path().join("runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let lock = generic.lock(Some(runtime.clone()));
    assert_eq!(
        lock.watched_file(),
        Some(runtime.join(KIOSK_SCREEN_STATE_FILE))
    );
    assert!(!lock.screen().unwrap().blanked);
    std::fs::write(
        runtime.join(KIOSK_SCREEN_STATE_FILE),
        format!(r#"{{"screen_blanked":true,"pid":{}}}"#, std::process::id()),
    )
    .unwrap();
    assert!(lock.screen().unwrap().blanked);
    // A file whose writer is gone says nothing.
    std::fs::write(
        runtime.join(KIOSK_SCREEN_STATE_FILE),
        r#"{"screen_blanked":true,"pid":0}"#,
    )
    .unwrap();
    assert!(!lock.screen().unwrap().blanked);
}
