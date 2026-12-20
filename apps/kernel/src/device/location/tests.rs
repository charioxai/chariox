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
struct Receiver(Arc<AtomicU32>);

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
    fn get_location(&self) -> std::collections::HashMap<u32, OwnedValue> {
        let utc = chrono::Utc::now().format("%H%M%S%.3f");
        let gga = format!("$GNGGA,{utc},0100.000,N,00200.000,W,1,09,0.8,0,M,0,M,,");
        std::collections::HashMap::from([(4, OwnedValue::try_from(Value::from(gga)).unwrap())])
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_bus_run_is_private_and_off_restores_other_modem_sources() {
    let dir = TestTempDir::new("location-bus");
    let bus = crate::device::test_bus::PrivateBus::start(dir.path(), "system");
    let flags = Arc::new(AtomicU32::new(1));
    let modem = bus.serve(MODEM.0).await;
    modem
        .object_server()
        .at(
            "/org/freedesktop/ModemManager1/Modem/0",
            Receiver(flags.clone()),
        )
        .await
        .unwrap();
    modem
        .object_server()
        .at("/org/freedesktop/ModemManager1", zbus::fdo::ObjectManager)
        .await
        .unwrap();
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
