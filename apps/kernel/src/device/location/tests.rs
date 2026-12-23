use super::*;
use crate::device::{DeviceEnvironment, DeviceServices};
use crate::local::{DeviceCommand, DeviceResult};
use crate::test_support::TestTempDir;

#[tokio::test]
async fn switch_defaults_off_and_never_opens_a_source_for_status() {
    let dir = TestTempDir::new("location-switch");
    let services = DeviceServices::new(DeviceEnvironment::without_buses(dir.path()));
    let ask = |cmd| services.handle(DeviceCommand::Location(cmd));
    let DeviceResult::Location { location } = ask(LocationCommand::Status {}).await.unwrap() else {
        panic!()
    };
    assert!(!location.enabled && !location.in_use && location.points.is_empty());
    assert!(ask(LocationCommand::Current {}).await.is_err());
    assert!(ask(LocationCommand::Start { interval_s: 1 }).await.is_err());
    assert!(ask(LocationCommand::SetEnabled { enabled: true })
        .await
        .is_ok());
    assert!(ask(LocationCommand::Start { interval_s: 0 }).await.is_err());
    assert!(ask(LocationCommand::SetEnabled { enabled: false })
        .await
        .is_ok());
}

use std::sync::atomic::{AtomicU32, Ordering};
use zbus::zvariant::{OwnedValue, Value};
#[derive(Default)]
struct Gate {
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
struct Receiver(Arc<AtomicU32>, Option<Arc<Gate>>);

#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Location")]
impl Receiver {
    #[zbus(property)]
    fn capabilities(&self) -> u32 {
        5
    }
    #[zbus(property)]
    fn enabled(&self) -> u32 {
        self.0.load(Ordering::SeqCst)
    }
    #[zbus(property)]
    fn signals_location(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn gps_refresh_rate(&self) -> u32 {
        30
    }
    #[zbus(property)]
    fn supported_assistance_data(&self) -> u32 {
        0
    }
    fn setup(&self, flags: u32, signal: bool) {
        assert!(!signal);
        self.0.store(flags, Ordering::SeqCst);
    }
    fn set_gps_refresh_rate(&self, _interval: u32) {}
    async fn get_location(&self) -> std::collections::HashMap<u32, OwnedValue> {
        if let Some(gate) = &self.1 {
            gate.started.notify_one();
            gate.release.notified().await;
        }
        let utc = chrono::Utc::now().format("%H%M%S%.3f");
        let gga = format!("$GNGGA,{utc},0100.000,N,00200.000,W,1,09,0.8,0,M,0,M,,");
        std::collections::HashMap::from([(4, OwnedValue::try_from(Value::from(gga)).unwrap())])
    }
}

async fn serve(
    bus: &crate::device::test_bus::PrivateBus,
    gate: Option<Arc<Gate>>,
) -> (zbus::Connection, Arc<AtomicU32>) {
    let flags = Arc::new(AtomicU32::new(1));
    let modem = bus.serve(MODEM.0).await;
    modem
        .object_server()
        .at(
            "/org/freedesktop/ModemManager1/Modem/0",
            Receiver(flags.clone(), gate),
        )
        .await
        .unwrap();
    modem
        .object_server()
        .at("/org/freedesktop/ModemManager1", zbus::fdo::ObjectManager)
        .await
        .unwrap();
    (modem, flags)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_bus_run_is_private_and_off_restores_other_modem_sources() {
    let dir = TestTempDir::new("location-bus");
    let bus = crate::device::test_bus::PrivateBus::start(dir.path(), "system");
    let (_modem, flags) = serve(&bus, None).await;
    let service = DeviceServices::new(bus.environment(dir.path()));
    let ask = |cmd, who| service.location_for(cmd, who);
    use LocationCommand::*;
    let alice = Some("Alice".to_owned());
    let other = Some("Assistant".to_owned());
    assert!(ask(SetEnabled { enabled: true }, alice.clone())
        .await
        .is_err());
    ask(SetEnabled { enabled: true }, None).await.unwrap();
    let DeviceResult::Location { location } = ask(Current {}, None).await.unwrap() else {
        panic!()
    };
    assert_eq!(location.points[0].accuracy_m, Some(4));
    assert!(location.points[0].accuracy_estimated);
    assert_eq!(flags.load(Ordering::SeqCst), 1);
    assert!(ask(Current {}, alice.clone()).await.is_err());
    assert!(ask(SetAgents { allowed: true }, other.clone())
        .await
        .is_err());
    ask(SetAgents { allowed: true }, None).await.unwrap();
    ask(Start { interval_s: 5 }, alice.clone()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let DeviceResult::Location { location } =
                ask(Track { offset: 0 }, alice.clone()).await.unwrap()
            else {
                panic!()
            };
            if !location.points.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(flags.load(Ordering::SeqCst), 5);
    let DeviceResult::Location { location } = ask(Status {}, None).await.unwrap() else {
        panic!()
    };
    assert!(
        location.in_use
            && location.tracking
            && location.points.is_empty()
            && location.track.is_none()
    );
    let DeviceResult::Location { location } = ask(Summary {}, other.clone()).await.unwrap() else {
        panic!()
    };
    assert!(location.points.is_empty());
    let track = location.track.unwrap();
    assert_eq!(track.first_accuracy_m, Some(4));
    assert!(track.first_fix_wait_ms.is_some());
    assert!(ask(Track { offset: 0 }, other.clone()).await.is_ok());
    ask(Stop {}, other.clone()).await.unwrap();
    assert_eq!(flags.load(Ordering::SeqCst), 1);
    assert!(ask(Track { offset: 0 }, alice.clone()).await.is_ok());
    ask(Start { interval_s: 1 }, alice.clone()).await.unwrap();
    ask(SetAgents { allowed: false }, None).await.unwrap();
    assert!(ask(Track { offset: 0 }, other).await.is_err());
    assert!(ask(Current {}, alice.clone()).await.is_err());
    assert!(ask(Track { offset: 0 }, None).await.is_ok());
    ask(Start { interval_s: 60 }, None).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let DeviceResult::Location { location } = ask(Track { offset: 0 }, None).await.unwrap()
            else {
                panic!()
            };
            if !location.points.is_empty() && flags.load(Ordering::SeqCst) == 1 {
                assert!(location.in_use);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // A long duty cycle must not make an old point appear current.
    assert!(ask(Current {}, None).await.is_ok());
    {
        let mut state = service.location.state.lock().await;
        state
            .run
            .as_mut()
            .unwrap()
            .points
            .last_mut()
            .unwrap()
            .time_ms = unix_epoch_ms() - 30_000;
    }
    assert!(ask(Current {}, None).await.is_err());
    assert!(ask(Track { offset: 0 }, None).await.is_ok());
    ask(SetEnabled { enabled: false }, None).await.unwrap();
    assert_eq!(flags.load(Ordering::SeqCst), 1);
    assert!(ask(Track { offset: 0 }, alice).await.is_err());
    ask(SetEnabled { enabled: true }, None).await.unwrap();
    assert!(ask(Track { offset: 0 }, None).await.is_err());
}

#[test]
fn fix_validation_time_distance_pace_and_pagination() {
    let now = 86_401_000;
    let gga = "$GPGGA,235959.00,0100.00,S,00200.00,W,1,08,1.0,0,M,,";
    let p = fixes::nmea(gga, now).unwrap();
    assert_eq!(p.time_ms, 86_399_000);
    assert_eq!(p.latitude_e7, -10_000_000);
    assert!(fixes::nmea(gga, now + 60000).is_none());
    assert!(fixes::nmea(&gga.replace(",1,08", ",0,08"), now).is_none());
    assert!(fixes::nmea(&format!("{gga}*ZZ"), now).is_none());
    assert!(fixes::geoclue("# device\n1\n2\n0\n20", now).is_some());
    assert!(fixes::geoclue("NaN\n2\n0\n20", now).is_none());
    let mut run = Run::new();
    for i in 0..=100 {
        let mut sample = p.clone();
        sample.time_ms += i * 1000;
        sample.latitude_e7 += i as i32 * 1000;
        run.push(sample.clone());
        run.push(sample);
    }
    run.ended = Some(run.started + 300000);
    let mut out = LocationResult::default();
    run.read(0, &mut out).unwrap();
    assert_eq!(out.points.len(), 100);
    let summary = out.track.unwrap();
    assert_eq!(summary.point_count, 101);
    assert_eq!(summary.next_offset, Some(100));
    assert_eq!(summary.distance_m, 1112);
    assert_eq!(summary.pace_s_per_km, Some(270));
}

#[test]
fn low_battery_widens_short_intervals_only() {
    assert_eq!(cadence(5, false), 5);
    assert_eq!(cadence(5, true), 15);
    assert_eq!(cadence(60, true), 60);
}

async fn enabled_service(
    bus: &crate::device::test_bus::PrivateBus,
    path: &std::path::Path,
) -> DeviceServices {
    let service = DeviceServices::new(bus.environment(path));
    service
        .location_for(LocationCommand::SetEnabled { enabled: true }, None)
        .await
        .unwrap();
    service
        .location_for(LocationCommand::SetAgents { allowed: true }, None)
        .await
        .unwrap();
    service
}

async fn live_run(service: &DeviceServices) {
    use LocationCommand::*;
    service
        .location_for(Start { interval_s: 1 }, Some("Runner".into()))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let DeviceResult::Location { location } =
                service.location_for(Summary {}, None).await.unwrap()
            else {
                panic!()
            };
            if location.track.unwrap().point_count > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn malformed_storage_never_prevents_status_or_stop() {
    use LocationCommand::*;
    let dir = TestTempDir::new("location-corrupt");
    let bus = crate::device::test_bus::PrivateBus::start(dir.path(), "system");
    let (_modem, flags) = serve(&bus, None).await;
    let service = enabled_service(&bus, dir.path()).await;
    live_run(&service).await;
    tokio::fs::write(service.environment.settings_dir.join(SWITCH), b"malformed")
        .await
        .unwrap();
    let status = service.location_for(Status {}, None).await;
    let stop = service.location_for(Stop {}, None).await;
    assert!(stop.is_ok());
    assert_eq!(flags.load(Ordering::SeqCst), 1);
    let DeviceResult::Location { location } = status.unwrap() else {
        panic!()
    };
    assert!(location.in_use && location.points.is_empty());
    assert!(service
        .location_for(SetEnabled { enabled: false }, None)
        .await
        .is_ok());
    assert!(service
        .location_for(SetEnabled { enabled: true }, None)
        .await
        .is_ok());
    assert!(service.location_for(Summary {}, None).await.is_err());
}

#[tokio::test]
async fn failed_writes_revoke_in_memory_and_device_off_drops_the_old_track() {
    use LocationCommand::*;
    let dir = TestTempDir::new("location-write-error");
    let bus = crate::device::test_bus::PrivateBus::start(dir.path(), "system");
    let (_modem, flags) = serve(&bus, None).await;
    let service = enabled_service(&bus, dir.path()).await;
    let ask = |cmd, agent| service.location_for(cmd, agent);
    let agent = Some("Assistant".to_owned());
    let temp = service
        .environment
        .settings_dir
        .join(format!("{SWITCH}.tmp"));
    live_run(&service).await;
    tokio::fs::create_dir(&temp).await.unwrap();
    assert!(ask(SetAgents { allowed: false }, None).await.is_err());
    assert_eq!(flags.load(Ordering::SeqCst), 1);
    let DeviceResult::Location { location } = ask(Status {}, None).await.unwrap() else {
        panic!()
    };
    assert!(!location.allow_agents && !location.in_use && location.issue.is_some());
    assert!(ask(Track { offset: 0 }, agent.clone()).await.is_err());
    let DeviceResult::Location { location } = ask(Summary {}, None).await.unwrap() else {
        panic!()
    };
    let stopped = location.track.unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let DeviceResult::Location { location } = ask(Summary {}, None).await.unwrap() else {
        panic!()
    };
    assert_eq!(location.track.unwrap(), stopped);
    tokio::fs::remove_dir(&temp).await.unwrap();
    ask(SetAgents { allowed: true }, None).await.unwrap();
    live_run(&service).await;
    tokio::fs::create_dir(&temp).await.unwrap();
    assert!(ask(SetEnabled { enabled: false }, None).await.is_err());
    assert_eq!(flags.load(Ordering::SeqCst), 1);
    let DeviceResult::Location { location } = ask(Status {}, None).await.unwrap() else {
        panic!()
    };
    assert!(!location.enabled && !location.in_use && location.issue.is_some());
    assert!(ask(Current {}, agent).await.is_err());
    tokio::fs::remove_dir(&temp).await.unwrap();
    ask(SetEnabled { enabled: true }, None).await.unwrap();
    assert!(ask(Summary {}, None).await.is_err());
}

#[tokio::test]
async fn revocation_while_a_fix_waits_for_the_lock_rejects_the_point() {
    let dir = TestTempDir::new("location-delayed-fix");
    let ctl = Controller::default();
    let task = Sampling {
        env: DeviceEnvironment::without_buses(dir.path()),
        state: ctl.state.clone(),
        changed: ctl.changed.clone(),
        stop: ctl.cancel.subscribe(),
        interval: Some(1),
    };
    let mut state = ctl.state.lock().await;
    state.run = Some(Run::new());
    state.active = Some(Active {
        agent: Some("Runner".into()),
        interval: Some(1),
        stopping: false,
    });
    let fix = fixes::geoclue("1\n2\n0\n20", unix_epoch_ms()).unwrap();
    let record = task.record(fix);
    tokio::pin!(record);
    tokio::select! {
        biased;
        _ = &mut record => panic!("write must wait for the state lock"),
        _ = std::future::ready(()) => {}
    }
    state.active.as_mut().unwrap().stopping = true;
    ctl.cancel.send_replace(());
    drop(state);
    assert!(!record.await.unwrap());
    assert!(ctl
        .state
        .lock()
        .await
        .run
        .as_ref()
        .unwrap()
        .points
        .is_empty());
}

#[tokio::test]
async fn revoke_cancels_pending_current_even_when_saving_fails() {
    use LocationCommand::*;
    let dir = TestTempDir::new("location-pending");
    let bus = crate::device::test_bus::PrivateBus::start(dir.path(), "system");
    let gate = Arc::new(Gate::default());
    let (_modem, flags) = serve(&bus, Some(gate.clone())).await;
    let service = enabled_service(&bus, dir.path()).await;
    let current = service.location_for(Current {}, Some("Runner".into()));
    let revoke = async {
        gate.started.notified().await;
        tokio::fs::create_dir(
            service
                .environment
                .settings_dir
                .join(format!("{SWITCH}.tmp")),
        )
        .await
        .unwrap();
        let revoked = service
            .location_for(SetAgents { allowed: false }, None)
            .await;
        gate.release.notify_one();
        assert!(revoked.is_err());
    };
    let (answer, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(current, revoke)
    })
    .await
    .unwrap();
    assert!(answer.is_err());
    assert_eq!(flags.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unreadable_initial_settings_and_unsaved_grants_stay_off() {
    use LocationCommand::*;
    let dir = TestTempDir::new("location-initial-error");
    let service = DeviceServices::new(DeviceEnvironment::without_buses(dir.path()));
    let file = service.environment.settings_dir.join(SWITCH);
    tokio::fs::create_dir_all(&file).await.unwrap();
    let DeviceResult::Location { location } = service.location_for(Status {}, None).await.unwrap()
    else {
        panic!()
    };
    assert!(!location.enabled && !location.allow_agents && location.issue.is_some());
    assert!(service
        .location_for(SetEnabled { enabled: true }, None)
        .await
        .is_err());
    assert!(service
        .location_for(SetAgents { allowed: true }, None)
        .await
        .is_err());
    let DeviceResult::Location { location } = service.location_for(Status {}, None).await.unwrap()
    else {
        panic!()
    };
    assert!(!location.enabled && !location.allow_agents && location.issue.is_some());
    tokio::fs::remove_dir(&file).await.unwrap();
    let DeviceResult::Location { location } = service
        .location_for(SetEnabled { enabled: false }, None)
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(!location.enabled && !location.allow_agents && location.issue.is_none());
}

#[tokio::test]
async fn retrying_off_persists_both_denials_across_restart_without_granting_access() {
    use LocationCommand::*;
    for device_off in [false, true] {
        let dir = TestTempDir::new("location-retry-off");
        let bus = crate::device::test_bus::PrivateBus::start(dir.path(), "system");
        let (_modem, flags) = serve(&bus, None).await;
        let service = enabled_service(&bus, dir.path()).await;
        live_run(&service).await;
        let tmp = service
            .environment
            .settings_dir
            .join(format!("{SWITCH}.tmp"));
        let deny = if device_off {
            SetEnabled { enabled: false }
        } else {
            SetAgents { allowed: false }
        };
        let agent = Some("Assistant".to_owned());
        tokio::fs::create_dir(&tmp).await.unwrap();
        assert!(service.location_for(deny.clone(), None).await.is_err());
        assert_eq!(flags.load(Ordering::SeqCst), 1);
        assert!(service
            .location_for(Track { offset: 0 }, agent.clone())
            .await
            .is_err());
        tokio::fs::remove_dir(&tmp).await.unwrap();
        let DeviceResult::Location { location } = service.location_for(deny, None).await.unwrap()
        else {
            panic!()
        };
        assert!(location.issue.is_none() && !location.in_use);
        assert!(location.points.is_empty() && location.track.is_none());
        assert_eq!(location.enabled, !device_off);
        assert_eq!(location.allow_agents, device_off);
        assert!(service
            .location_for(Track { offset: 0 }, agent.clone())
            .await
            .is_err());
        assert_eq!(
            service.location_for(Summary {}, None).await.is_ok(),
            !device_off
        );
        drop(service);
        let restarted = DeviceServices::new(bus.environment(dir.path()));
        let DeviceResult::Location { location } =
            restarted.location_for(Status {}, None).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(location.enabled, !device_off);
        assert_eq!(location.allow_agents, device_off);
        assert!(location.issue.is_none() && !location.in_use);
        assert!(restarted
            .location_for(Start { interval_s: 1 }, agent)
            .await
            .is_err());
        assert_eq!(flags.load(Ordering::SeqCst), 1);
    }
}
