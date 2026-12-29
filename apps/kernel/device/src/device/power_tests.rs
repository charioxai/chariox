// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The battery against a UPower stand-in served on a private D-Bus with UPower's own object
//! paths, interfaces, property names and numbers.
use super::test_bus::PrivateBus;
use super::*;
use crate::local::{BatteryState, BatteryWarning, NotChargingReason, PowerCommand, PowerState};
use crate::test_support::TestTempDir;
use std::sync::{Arc, Mutex, MutexGuard};

// UpDeviceKind.
const KIND_UNKNOWN: u32 = 0;
const KIND_LINE_POWER: u32 = 1;
const KIND_BATTERY: u32 = 2;
const KIND_UPS: u32 = 3;
// UpDeviceState.
const CHARGING: u32 = 1;
const DISCHARGING: u32 = 2;
const FULLY_CHARGED: u32 = 4;
const PENDING_CHARGE: u32 = 5;
// UpDeviceLevel.
const LEVEL_NONE: u32 = 1;
const LEVEL_LOW: u32 = 3;

/// What UPower knows about the machine's power.
#[derive(Clone)]
struct World {
    kind: u32,
    present: bool,
    state: u32,
    percentage: f64,
    time_to_empty: i64,
    time_to_full: i64,
    warning_level: u32,
    on_battery: bool,
    temperature: f64,
    hangs: bool,
}

/// The OnePlus 6 on its charger: full at 98 percent.
impl Default for World {
    fn default() -> Self {
        Self {
            kind: KIND_BATTERY,
            present: true,
            state: FULLY_CHARGED,
            percentage: 98.0,
            time_to_empty: 0,
            time_to_full: 0,
            warning_level: LEVEL_NONE,
            on_battery: false,
            temperature: 0.0,
            hangs: false,
        }
    }
}

#[derive(Clone)]
struct Shared(Arc<Mutex<World>>);

impl Shared {
    fn get(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

struct DisplayDevice(Shared);

#[zbus::interface(name = "org.freedesktop.UPower.Device")]
impl DisplayDevice {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> u32 {
        self.0.get().kind
    }
    #[zbus(property)]
    fn is_present(&self) -> bool {
        self.0.get().present
    }
    #[zbus(property)]
    async fn state(&self) -> u32 {
        let hangs = self.0.get().hangs;
        if hangs {
            std::future::pending::<()>().await;
        }
        self.0.get().state
    }
    #[zbus(property)]
    fn percentage(&self) -> f64 {
        self.0.get().percentage
    }
    #[zbus(property)]
    fn time_to_empty(&self) -> i64 {
        self.0.get().time_to_empty
    }
    #[zbus(property)]
    fn time_to_full(&self) -> i64 {
        self.0.get().time_to_full
    }
    #[zbus(property)]
    fn warning_level(&self) -> u32 {
        self.0.get().warning_level
    }
    #[zbus(property)]
    fn temperature(&self) -> f64 {
        self.0.get().temperature
    }
}

struct UPower(Shared);

#[zbus::interface(name = "org.freedesktop.UPower")]
impl UPower {
    #[zbus(property)]
    fn on_battery(&self) -> bool {
        self.0.get().on_battery
    }
}

struct Machine {
    _temp: TestTempDir,
    _bus: PrivateBus,
    _upower: Option<zbus::Connection>,
    services: DeviceServices,
    world: Shared,
}

async fn machine_with(world: World, upower_runs: bool, shorten: fn(&mut DeviceWaits)) -> Machine {
    let temp = TestTempDir::new("device-power");
    let bus = PrivateBus::start(temp.path(), "system");
    let world = Shared(Arc::new(Mutex::new(world)));
    let upower = if upower_runs {
        let upower = bus.serve("org.freedesktop.UPower").await;
        let server = upower.object_server();
        server
            .at("/org/freedesktop/UPower", UPower(world.clone()))
            .await
            .unwrap();
        server
            .at(
                "/org/freedesktop/UPower/devices/DisplayDevice",
                DisplayDevice(world.clone()),
            )
            .await
            .unwrap();
        Some(upower)
    } else {
        None
    };
    let mut environment = bus.environment(temp.path());
    shorten(&mut environment.waits);
    Machine {
        _temp: temp,
        _bus: bus,
        _upower: upower,
        services: DeviceServices::new(environment),
        world,
    }
}

async fn machine(world: World) -> Machine {
    machine_with(world, true, |_| {}).await
}

impl Machine {
    async fn status(&self) -> Result<PowerState, DaemonError> {
        let command = DeviceCommand::Power(PowerCommand::Status);
        match self.services.handle(command).await? {
            DeviceResult::Power { power } => Ok(power),
            other => panic!("expected the battery's state, got {other:?}"),
        }
    }
}

impl Machine {
    async fn set_battery_saving(&self, enabled: bool) -> Result<PowerState, DaemonError> {
        let command = DeviceCommand::Power(PowerCommand::SetBatterySaving { enabled });
        match self.services.handle(command).await? {
            DeviceResult::Power { power } => Ok(power),
            other => panic!("expected the battery's state, got {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn battery_saving_is_kept_and_answers_with_the_state_after_it() {
    let phone = machine(World::default()).await;

    let on = phone.set_battery_saving(true).await.unwrap();

    assert_eq!((on.battery_percent, on.battery_saving), (98, Some(true)));
    assert_eq!(phone.status().await.unwrap(), on);
    // Another kernel process on the same machine, as after a restart.
    let restarted = DeviceServices::new(phone.services.environment.clone());
    assert!(restarted.battery_saving_on().await);
    let off = phone.set_battery_saving(false).await.unwrap();
    assert_eq!(off.battery_saving, Some(false));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_battery_has_no_battery_saving() {
    let desktop = machine(World {
        kind: KIND_UNKNOWN,
        present: false,
        ..World::default()
    })
    .await;

    let DeviceResult::Areas { areas } =
        desktop.services.handle(DeviceCommand::Areas).await.unwrap()
    else {
        panic!("expected device areas");
    };
    let power_area = areas
        .into_iter()
        .find(|entry| entry.area == crate::local::DeviceArea::Power)
        .expect("power area entry");
    assert_eq!(
        power_area.availability,
        crate::local::DeviceAvailability::Absent {
            reason: "This machine has no battery, which is normal for a desktop or a server. It runs on external power.".into(),
        }
    );

    let (refused, _) = code(desktop.set_battery_saving(true).await.unwrap_err());

    assert_eq!(refused, "power_no_battery");
    assert!(!desktop.services.battery_saving_on().await);
}

fn code(error: DaemonError) -> (String, String) {
    match error {
        DaemonError::MachineRequest { code, message } => (code, message),
        other => panic!("expected a machine request refusal, got {other:?}"),
    }
}

fn refusal(code: &str, message: &str) -> (String, String) {
    (code.to_owned(), message.to_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_reports_a_full_battery_on_the_charger() {
    let phone = machine(World::default()).await;

    let power = phone.status().await.unwrap();

    assert_eq!(
        power,
        PowerState {
            battery_percent: 98,
            state: BatteryState::Full,
            seconds_to_empty: None,
            seconds_to_full: None,
            on_external_power: true,
            warning: BatteryWarning::None,
            not_charging_reason: None,
            battery_saving: Some(false),
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_discharging_battery_tells_how_long_it_lasts() {
    let phone = machine(World {
        state: DISCHARGING,
        percentage: 17.6,
        time_to_empty: 5400,
        warning_level: LEVEL_LOW,
        on_battery: true,
        ..World::default()
    })
    .await;

    let power = phone.status().await.unwrap();

    assert_eq!(
        power,
        PowerState {
            battery_percent: 18,
            state: BatteryState::Discharging,
            seconds_to_empty: Some(5400),
            seconds_to_full: None,
            on_external_power: false,
            warning: BatteryWarning::Low,
            not_charging_reason: None,
            battery_saving: Some(false),
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_charging_battery_tells_how_long_until_it_is_full() {
    let phone = machine(World {
        state: CHARGING,
        percentage: 57.0,
        time_to_full: 2700,
        ..World::default()
    })
    .await;

    let power = phone.status().await.unwrap();

    assert_eq!(
        power,
        PowerState {
            battery_percent: 57,
            state: BatteryState::Charging,
            seconds_to_empty: None,
            seconds_to_full: Some(2700),
            on_external_power: true,
            warning: BatteryWarning::None,
            not_charging_reason: None,
            battery_saving: Some(false),
        }
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_upower_state_and_warning_level_has_its_plain_name() {
    let phone = machine(World::default()).await;

    let mut states = Vec::new();
    for state in 0..=7 {
        phone.world.get().state = state;
        states.push(phone.status().await.unwrap().state);
    }
    let mut warnings = Vec::new();
    for level in 0..=6 {
        phone.world.get().warning_level = level;
        warnings.push(phone.status().await.unwrap().warning);
    }

    assert_eq!(
        states,
        [
            BatteryState::Unknown,
            BatteryState::Charging,
            BatteryState::Discharging,
            // Empty.
            BatteryState::Discharging,
            BatteryState::Full,
            // Waiting to charge, waiting to discharge.
            BatteryState::NotCharging,
            BatteryState::NotCharging,
            BatteryState::Unknown,
        ]
    );
    assert_eq!(
        warnings,
        [
            BatteryWarning::None,
            BatteryWarning::None,
            // A UPS in use, which is no warning about its charge.
            BatteryWarning::None,
            BatteryWarning::Low,
            BatteryWarning::Critical,
            BatteryWarning::ShutdownImminent,
            BatteryWarning::None,
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ups_counts_as_the_machines_battery() {
    let server = machine(World {
        kind: KIND_UPS,
        state: DISCHARGING,
        percentage: 64.4,
        time_to_empty: 1260,
        on_battery: true,
        ..World::default()
    })
    .await;

    let power = server.status().await.unwrap();

    assert_eq!(
        (power.battery_percent, power.state, power.seconds_to_empty),
        (64, BatteryState::Discharging, Some(1260))
    );
    assert!(!power.on_external_power);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_battery_says_that_this_is_normal() {
    let no_battery = refusal(
        "power_no_battery",
        "This machine has no battery, which is normal for a desktop or a server. It runs on external power.",
    );
    for (kind, present) in [
        (KIND_UNKNOWN, false),
        (KIND_LINE_POWER, true),
        (KIND_BATTERY, false),
    ] {
        let desktop = machine(World {
            kind,
            present,
            percentage: 0.0,
            ..World::default()
        })
        .await;

        let refused = desktop.status().await.unwrap_err();

        assert_eq!(code(refused), no_battery, "{kind} {present}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_upower_that_never_answers_ends_the_request() {
    let phone = machine_with(
        World {
            hangs: true,
            ..World::default()
        },
        true,
        |waits| waits.call = Duration::from_millis(300),
    )
    .await;

    let refused = phone.status().await.unwrap_err();

    assert_eq!(
        code(refused),
        refusal(
            "power_unavailable",
            "The battery service of this machine did not answer in time. Try again."
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_upower_says_so() {
    let log = crate::logging::capture::start();
    let server = machine_with(World::default(), false, |_| {}).await;

    let refused = server.status().await.unwrap_err();

    assert_eq!(
        code(refused),
        refusal(
            "power_unavailable",
            "The battery service of this machine does not answer. Try again, and restart the machine if it stays this way."
        )
    );
    assert!(
        logged(
            &log,
            "UPower does not answer a battery request",
            "org.freedesktop.UPower"
        ),
        "{:?}",
        log.records()
    );
}

#[test]
fn row_1399_classify_not_charging_reason_covers_every_sysfs_cause() {
    let write = |root: &std::path::Path, supply: &str, files: &[(&str, &str)]| {
        let dir = root.join(supply);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, content) in files {
            std::fs::write(dir.join(name), content).unwrap();
        }
    };

    // 1. Paused via input_suspend
    let t1 = TestTempDir::new("power-paused");
    write(
        t1.path(),
        "bq27411-0",
        &[("type", "Battery\n"), ("input_suspend", "1\n")],
    );
    assert_eq!(
        super::power::classify_not_charging_reason(
            t1.path(),
            BatteryState::NotCharging,
            86,
            true,
            None
        ),
        Some(NotChargingReason::Paused)
    );

    // 2. Thermal via JEITA health / high battery temp
    let t2 = TestTempDir::new("power-thermal");
    write(
        t2.path(),
        "bq27411-0",
        &[
            ("type", "Battery\n"),
            ("health", "Warm\n"),
            ("temp", "465\n"),
        ],
    );
    assert_eq!(
        super::power::classify_not_charging_reason(
            t2.path(),
            BatteryState::NotCharging,
            86,
            true,
            None
        ),
        Some(NotChargingReason::Thermal)
    );

    // 3. Charge limit reached via charge_control_end_threshold
    let t3 = TestTempDir::new("power-limit");
    write(
        t3.path(),
        "battery",
        &[
            ("type", "Battery\n"),
            ("charge_control_end_threshold", "80\n"),
        ],
    );
    assert_eq!(
        super::power::classify_not_charging_reason(
            t3.path(),
            BatteryState::NotCharging,
            80,
            true,
            None
        ),
        Some(NotChargingReason::ChargeLimit)
    );

    // 4. Weak USB source (mainline pmi8998-charger uses current_max=500000 + usb_type=[SDP])
    let t4 = TestTempDir::new("power-weak");
    write(
        t4.path(),
        "pmi8998-charger",
        &[
            ("type", "USB\n"),
            ("online", "1\n"),
            ("health", "Good\n"),
            ("usb_type", "Unknown [SDP] DCP CDP\n"),
            ("current_max", "500000\n"),
        ],
    );
    assert_eq!(
        super::power::classify_not_charging_reason(
            t4.path(),
            BatteryState::NotCharging,
            86,
            true,
            None
        ),
        Some(NotChargingReason::WeakCharger)
    );

    // 4b. Charger-node thermal health (mainline pmi8998-charger exposes health, bq27411-0 does not)
    let t4b = TestTempDir::new("power-charger-thermal");
    write(
        t4b.path(),
        "bq27411-0",
        &[("type", "Battery\n"), ("temp", "440\n")],
    );
    write(
        t4b.path(),
        "pmi8998-charger",
        &[("type", "USB\n"), ("online", "1\n"), ("health", "Warm\n")],
    );
    assert_eq!(
        super::power::classify_not_charging_reason(
            t4b.path(),
            BatteryState::NotCharging,
            86,
            true,
            None
        ),
        Some(NotChargingReason::Thermal)
    );

    // 5. Full at >= 98% on external power (even when a charger reports 500 mA SDP limit, e.g. PMI8998 USB 5/1 mode)
    let t5 = TestTempDir::new("power-full");
    assert_eq!(
        super::power::classify_not_charging_reason(
            t5.path(),
            BatteryState::NotCharging,
            99,
            true,
            None
        ),
        Some(NotChargingReason::Full)
    );
    assert_eq!(
        super::power::classify_not_charging_reason(
            t4.path(),
            BatteryState::NotCharging,
            99,
            true,
            None
        ),
        Some(NotChargingReason::Full)
    );

    // 6. Plugged in while discharging classifies as WeakCharger (even at 99%)
    assert_eq!(
        super::power::classify_not_charging_reason(
            t5.path(),
            BatteryState::Discharging,
            86,
            true,
            None
        ),
        Some(NotChargingReason::WeakCharger)
    );
    assert_eq!(
        super::power::classify_not_charging_reason(
            t5.path(),
            BatteryState::Discharging,
            99,
            true,
            None
        ),
        Some(NotChargingReason::WeakCharger)
    );

    // 7. Charging or unplugged never reports a not_charging_reason
    assert_eq!(
        super::power::classify_not_charging_reason(
            t2.path(),
            BatteryState::Charging,
            86,
            true,
            Some(48.0)
        ),
        None
    );
    assert_eq!(
        super::power::classify_not_charging_reason(
            t2.path(),
            BatteryState::Discharging,
            86,
            false,
            Some(48.0)
        ),
        None
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_1399_upower_warm_not_charging_reports_thermal_reason() {
    let phone = machine(World {
        state: PENDING_CHARGE,
        percentage: 86.0,
        on_battery: false,
        temperature: 47.2,
        ..World::default()
    })
    .await;

    let power = phone.status().await.unwrap();
    assert_eq!(power.state, BatteryState::NotCharging);
    assert_eq!(power.not_charging_reason, Some(NotChargingReason::Thermal));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row_1399_status_reads_configured_power_supply_dir() {
    let phone = machine(World {
        state: PENDING_CHARGE,
        percentage: 86.0,
        on_battery: false,
        temperature: 40.5,
        ..World::default()
    })
    .await;
    let charger = phone._temp.path().join("no-power-supply/pmi8998-charger");
    std::fs::create_dir_all(&charger).unwrap();
    std::fs::write(charger.join("type"), "USB\n").unwrap();
    std::fs::write(charger.join("online"), "1\n").unwrap();
    std::fs::write(charger.join("health"), "Warm\n").unwrap();

    let power = phone.status().await.unwrap();
    assert_eq!(power.state, BatteryState::NotCharging);
    assert_eq!(power.not_charging_reason, Some(NotChargingReason::Thermal));
}
