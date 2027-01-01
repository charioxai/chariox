// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Real private-bus + KernelRuntimeState tests for Row 1441: confirmation + timed auto-revert
//! safeguard when a remote session or agent disables Wi-Fi, mobile data, or enables airplane mode.
use super::tests::fixture;
use crate::device::connectivity_guard::CONNECTIVITY_REVERT_FILE;
use crate::device::test_bus::PrivateBus;
use crate::device::{DeviceServices, Followed};
use crate::local::{
    AirplaneCommand, DeviceArea, DeviceCommand, DeviceRequest, DeviceResult, KernelConnectionClass,
    LocalDaemonRequest, MobileCommand, WifiCommand,
};
use crate::runtime::command::KernelCommand;
use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
use crate::session::RuntimeInteraction;
use crate::test_support::TestTempDir;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

type SettingsMap = HashMap<String, HashMap<String, OwnedValue>>;

const MODEM_PATH: &str = "/org/freedesktop/ModemManager1/Modem/0";
const SIM_PATH: &str = "/org/freedesktop/ModemManager1/SIM/1";
const WIFI_DEV_PATH: &str = "/org/freedesktop/NetworkManager/Devices/1";
const MODEM_DEV_PATH: &str = "/org/freedesktop/NetworkManager/Devices/2";
const DATA_CONN_PATH: &str = "/org/freedesktop/NetworkManager/Settings/1";
const ACTIVE_DATA_PATH: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";

const DEVICE_TYPE_WIFI: u32 = 2;
const DEVICE_TYPE_MODEM: u32 = 8;
const NM_DISCONNECTED: u32 = 30;
const NM_ACTIVATED: u32 = 100;
const MM_LOCK_NONE: u32 = 1;
const MM_REG_HOME: u32 = 1;
const MM_TECH_LTE: u32 = 1 << 14;

fn obj_path(raw: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(raw).unwrap()
}

fn owned(value: Value<'_>) -> OwnedValue {
    OwnedValue::try_from(value).unwrap()
}

struct RadioWorld {
    wifi_enabled: bool,
    // Drop the reply path as the radio goes down, before the D-Bus call returns.
    wifi_caller: Option<tokio::sync::oneshot::Receiver<DeviceResult>>,
    wwan_enabled: bool,
    bluetooth_powered: bool,
    mobile_autoconnect: bool,
    mobile_active: bool,
    /// When true, `get_devices` fails once `wifi_enabled` becomes false (simulates a disable
    /// where the D-Bus write turned Wi-Fi off and the follow-up status read failed).
    fail_get_devices_when_wifi_off: bool,
    /// Number of remaining `set_wireless_enabled(true)` calls to refuse before succeeding.
    refuse_wifi_enable_attempts: usize,
    /// When set, `FakeDataConnection::update` signals `entered`, awaits `release`, and fails.
    pause_and_fail_mobile_update: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
}

impl Default for RadioWorld {
    fn default() -> Self {
        Self {
            wifi_enabled: true,
            wifi_caller: None,
            wwan_enabled: true,
            bluetooth_powered: true,
            mobile_autoconnect: true,
            mobile_active: true,
            fail_get_devices_when_wifi_off: false,
            refuse_wifi_enable_attempts: 0,
            pause_and_fail_mobile_update: None,
        }
    }
}

#[derive(Clone)]
struct SharedWorld(Arc<Mutex<RadioWorld>>);

impl SharedWorld {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(RadioWorld::default())))
    }
}

struct FakeNetworkManager(SharedWorld);
#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl FakeNetworkManager {
    fn get_devices(&self) -> zbus::fdo::Result<Vec<OwnedObjectPath>> {
        let world = self.0 .0.lock().unwrap();
        if world.fail_get_devices_when_wifi_off && !world.wifi_enabled {
            return Err(zbus::fdo::Error::Failed(
                "NetworkManager device list unavailable".into(),
            ));
        }
        Ok(vec![obj_path(WIFI_DEV_PATH), obj_path(MODEM_DEV_PATH)])
    }

    fn activate_connection(
        &self,
        _connection: OwnedObjectPath,
        _device: OwnedObjectPath,
        _specific_object: OwnedObjectPath,
    ) -> OwnedObjectPath {
        let mut world = self.0 .0.lock().unwrap();
        world.mobile_active = true;
        obj_path(ACTIVE_DATA_PATH)
    }

    fn add_and_activate_connection(
        &self,
        _connection: SettingsMap,
        _device: OwnedObjectPath,
        _specific_object: OwnedObjectPath,
    ) -> (OwnedObjectPath, OwnedObjectPath) {
        let mut world = self.0 .0.lock().unwrap();
        world.mobile_autoconnect = true;
        world.mobile_active = true;
        (obj_path(DATA_CONN_PATH), obj_path(ACTIVE_DATA_PATH))
    }

    fn deactivate_connection(&self, _active: OwnedObjectPath) {
        self.0 .0.lock().unwrap().mobile_active = false;
    }

    #[zbus(property)]
    fn wireless_enabled(&self) -> bool {
        self.0 .0.lock().unwrap().wifi_enabled
    }

    #[zbus(property)]
    fn set_wireless_enabled(&mut self, enabled: bool) -> zbus::fdo::Result<()> {
        let mut world = self.0 .0.lock().unwrap();
        if enabled && world.refuse_wifi_enable_attempts > 0 {
            world.refuse_wifi_enable_attempts -= 1;
            return Err(zbus::fdo::Error::Failed("Wi-Fi radio busy".into()));
        }
        world.wifi_enabled = enabled;
        if !enabled {
            drop(world.wifi_caller.take());
        }
        Ok(())
    }

    #[zbus(property)]
    fn wireless_hardware_enabled(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn wwan_enabled(&self) -> bool {
        self.0 .0.lock().unwrap().wwan_enabled
    }

    #[zbus(property)]
    fn set_wwan_enabled(&mut self, enabled: bool) {
        let mut world = self.0 .0.lock().unwrap();
        world.wwan_enabled = enabled;
        if !enabled {
            world.mobile_active = false;
        }
    }
}

struct FakeNmSettings;
#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl FakeNmSettings {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        vec![obj_path(DATA_CONN_PATH)]
    }
}

struct FakeDataConnection(SharedWorld);
#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl FakeDataConnection {
    fn get_settings(&self) -> SettingsMap {
        let world = self.0 .0.lock().unwrap();
        let mut conn = HashMap::new();
        conn.insert("id".to_owned(), owned(Value::from("carrier-data")));
        conn.insert("type".to_owned(), owned(Value::from("gsm")));
        conn.insert(
            "autoconnect".to_owned(),
            owned(Value::from(world.mobile_autoconnect)),
        );
        let mut gsm = HashMap::new();
        gsm.insert("apn".to_owned(), owned(Value::from("internet")));
        gsm.insert("home-only".to_owned(), owned(Value::from(true)));
        let mut map = HashMap::new();
        map.insert("connection".to_owned(), conn);
        map.insert("gsm".to_owned(), gsm);
        map
    }

    async fn update(&self, properties: SettingsMap) -> zbus::fdo::Result<()> {
        let pause = self
            .0
             .0
            .lock()
            .unwrap()
            .pause_and_fail_mobile_update
            .take();
        if let Some((entered, release)) = pause {
            entered.notify_one();
            release.notified().await;
            return Err(zbus::fdo::Error::Failed(
                "data profile write refused".into(),
            ));
        }
        if let Some(autoconnect) = properties
            .get("connection")
            .and_then(|section| section.get("autoconnect"))
            .and_then(|value| value.downcast_ref::<bool>().ok())
        {
            self.0 .0.lock().unwrap().mobile_autoconnect = autoconnect;
        }
        Ok(())
    }

    fn delete(&self) {}
}

struct FakeWifiDevice(SharedWorld);
#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl FakeWifiDevice {
    fn disconnect(&self) {}
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        DEVICE_TYPE_WIFI
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        if self.0 .0.lock().unwrap().wifi_enabled {
            NM_ACTIVATED
        } else {
            NM_DISCONNECTED
        }
    }
    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        obj_path("/")
    }
}

struct FakeWireless;
#[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl FakeWireless {
    fn get_all_access_points(&self) -> Vec<OwnedObjectPath> {
        Vec::new()
    }
    fn request_scan(&self, _options: HashMap<String, OwnedValue>) {}
    #[zbus(property)]
    fn active_access_point(&self) -> OwnedObjectPath {
        obj_path("/")
    }
}

struct FakeModemDevice(SharedWorld);
#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl FakeModemDevice {
    fn disconnect(&self) {
        self.0 .0.lock().unwrap().mobile_active = false;
    }
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        DEVICE_TYPE_MODEM
    }
    #[zbus(property)]
    fn udi(&self) -> String {
        MODEM_PATH.to_owned()
    }
    #[zbus(property)]
    fn interface(&self) -> String {
        "wwan0".to_owned()
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        let world = self.0 .0.lock().unwrap();
        if world.wwan_enabled && world.mobile_active {
            NM_ACTIVATED
        } else {
            NM_DISCONNECTED
        }
    }
    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        let world = self.0 .0.lock().unwrap();
        if world.wwan_enabled && world.mobile_active {
            obj_path(ACTIVE_DATA_PATH)
        } else {
            obj_path("/")
        }
    }
}

struct FakeModem;
#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem")]
impl FakeModem {
    #[zbus(property)]
    fn sim(&self) -> OwnedObjectPath {
        obj_path(SIM_PATH)
    }
    #[zbus(property)]
    fn own_numbers(&self) -> Vec<String> {
        Vec::new()
    }
    #[zbus(property)]
    fn unlock_required(&self) -> u32 {
        MM_LOCK_NONE
    }
    #[zbus(property)]
    fn unlock_retries(&self) -> HashMap<u32, u32> {
        HashMap::new()
    }
    #[zbus(property)]
    fn state_failed_reason(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn access_technologies(&self) -> u32 {
        MM_TECH_LTE
    }
    #[zbus(property)]
    fn signal_quality(&self) -> (u32, bool) {
        (80, true)
    }
}

struct FakeModem3gpp;
#[zbus::interface(name = "org.freedesktop.ModemManager1.Modem.Modem3gpp")]
impl FakeModem3gpp {
    #[zbus(property)]
    fn operator_name(&self) -> String {
        "TestTel".to_owned()
    }
    #[zbus(property)]
    fn registration_state(&self) -> u32 {
        MM_REG_HOME
    }
}

struct FakeBluetoothAdapter(SharedWorld);
#[zbus::interface(name = "org.bluez.Adapter1")]
impl FakeBluetoothAdapter {
    #[zbus(property)]
    fn powered(&self) -> bool {
        self.0 .0.lock().unwrap().bluetooth_powered
    }
    #[zbus(property)]
    fn set_powered(&mut self, powered: bool) {
        self.0 .0.lock().unwrap().bluetooth_powered = powered;
    }
}

struct FakePhone {
    temp: TestTempDir,
    bus: PrivateBus,
    world: SharedWorld,
    services: Arc<DeviceServices>,
    _nm: zbus::Connection,
    _mm: zbus::Connection,
    _bt: zbus::Connection,
}

impl FakePhone {
    async fn start(label: &str, revert_wait: Duration) -> Self {
        let temp = TestTempDir::new(label);
        let bus = PrivateBus::start(temp.path(), "system");
        let world = SharedWorld::new();

        let nm = bus.serve("org.freedesktop.NetworkManager").await;
        nm.object_server()
            .at(
                "/org/freedesktop/NetworkManager",
                FakeNetworkManager(world.clone()),
            )
            .await
            .unwrap();
        nm.object_server()
            .at("/org/freedesktop/NetworkManager/Settings", FakeNmSettings)
            .await
            .unwrap();
        nm.object_server()
            .at(DATA_CONN_PATH, FakeDataConnection(world.clone()))
            .await
            .unwrap();
        nm.object_server()
            .at(WIFI_DEV_PATH, FakeWifiDevice(world.clone()))
            .await
            .unwrap();
        nm.object_server()
            .at(WIFI_DEV_PATH, FakeWireless)
            .await
            .unwrap();
        nm.object_server()
            .at(MODEM_DEV_PATH, FakeModemDevice(world.clone()))
            .await
            .unwrap();

        let mm = bus.serve("org.freedesktop.ModemManager1").await;
        mm.object_server()
            .at("/org/freedesktop/ModemManager1", zbus::fdo::ObjectManager)
            .await
            .unwrap();
        mm.object_server().at(MODEM_PATH, FakeModem).await.unwrap();
        mm.object_server()
            .at(MODEM_PATH, FakeModem3gpp)
            .await
            .unwrap();

        let bt = bus.serve("org.bluez").await;
        bt.object_server()
            .at("/", zbus::fdo::ObjectManager)
            .await
            .unwrap();
        bt.object_server()
            .at("/org/bluez/hci0", FakeBluetoothAdapter(world.clone()))
            .await
            .unwrap();

        let mut env = bus.environment(temp.path());
        env.waits.connectivity_revert = revert_wait;
        env.waits.connectivity_revert_retry = Duration::from_millis(10);
        let services = Arc::new(DeviceServices::new(env));
        Self {
            temp,
            bus,
            world,
            services,
            _nm: nm,
            _mm: mm,
            _bt: bt,
        }
    }

    fn restart_services(&self, revert_wait: Duration) -> Arc<DeviceServices> {
        let mut env = self.bus.environment(self.temp.path());
        env.waits.connectivity_revert = revert_wait;
        env.waits.connectivity_revert_retry = Duration::from_millis(10);
        Arc::new(DeviceServices::new(env))
    }

    fn revert_file_exists(&self) -> bool {
        self.services
            .device_environment_settings_dir()
            .join(CONNECTIVITY_REVERT_FILE)
            .exists()
    }
}

fn caller_for(
    command: &DeviceCommand,
    class: KernelConnectionClass,
    metaagent_id: Option<&str>,
    same_computer: bool,
) -> KernelCommand {
    let request = LocalDaemonRequest::Device(DeviceRequest {
        command: command.clone(),
    });
    let mut cmd = KernelCommand::from_local_request("connectivity-test", None, None, &request);
    cmd.caller.connection_class = Some(class);
    cmd.caller.metaagent_id = metaagent_id.map(str::to_owned);
    cmd.same_computer = same_computer;
    cmd
}

async fn wait_for_card(
    state: &crate::runtime::state::KernelRuntimeState,
    owner: &str,
    id_prefix: &str,
) -> RuntimeInteraction {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some((_, _, card)) = state
                .open_kernel_wide_inbox_interactions(owner)
                .into_iter()
                .find(|(scope, _, card)| {
                    scope == ACCESS_INTERACTION_SCOPE && card.id().starts_with(id_prefix)
                })
            {
                break card;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected kernel-wide card starting with {id_prefix}"))
}

/// The owner answers the card that waits before a change; the radio is still on until then.
async fn answer_approval(
    state: &crate::runtime::state::KernelRuntimeState,
    owner: &str,
    phone: &FakePhone,
    choice: &str,
) {
    let card = wait_for_card(state, owner, "connectivity-approve-").await;
    {
        let world = phone.world.0.lock().unwrap();
        assert!(world.wifi_enabled && world.wwan_enabled && world.mobile_autoconnect);
    }
    state
        .resolve_terminal_runtime_interaction(
            ACCESS_INTERACTION_SCOPE,
            card.id(),
            choice,
            None,
            Some(owner),
        )
        .await
        .unwrap();
}

async fn wait_until<F>(deadline: Duration, mut pred: F)
where
    F: FnMut() -> bool,
{
    tokio::time::timeout(deadline, async {
        loop {
            if pred() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("condition did not become true before deadline");
}

#[test]
fn connectivity_card_copy_is_registered_on_card_action_without_kernel_wording() {
    let keys = [
        "connectivity_agent_title",
        "connectivity_agent_message",
        "connectivity_agent_allow",
        "connectivity_agent_deny",
        "connectivity_action_wifi_off",
        "connectivity_action_mobile_off",
        "connectivity_action_airplane_on",
        "connectivity_revert_title",
        "connectivity_revert_message",
        "connectivity_revert_keep",
        "connectivity_revert_now",
        "connectivity_state_wifi_off",
        "connectivity_state_mobile_off",
        "connectivity_state_airplane_on",
        "connectivity_state_multiple",
        "connectivity_summary_remote",
        "connectivity_summary_agent",
    ];
    for key in keys {
        let value = crate::session::runtime_card_copy("card_action", key)
            .unwrap_or_else(|| panic!("missing card_action copy key: {key}"));
        assert!(!value.trim().is_empty(), "empty copy for {key}");
        assert!(
            !value.to_ascii_lowercase().contains("kernel"),
            "UI card copy {key} must say machine, not kernel: {value}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_wifi_disable_auto_reverts_when_unconfirmed_while_raw_unguarded_strands() {
    crate::test_support::isolated_env_test!();
    // Negative control: raw unguarded DeviceServices::handle leaves Wi-Fi permanently off.
    let unguarded = FakePhone::start("conn-unguarded", Duration::from_millis(120)).await;
    unguarded
        .services
        .handle(DeviceCommand::Wifi(WifiCommand::SetEnabled {
            enabled: false,
        }))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(!unguarded.world.0.lock().unwrap().wifi_enabled);
    assert!(!unguarded.revert_file_exists());

    // Guarded remote path: turns Wi-Fi off, opens confirmation card, persists restore point,
    // and automatically re-enables Wi-Fi + notifies panel watch when unconfirmed.
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let phone = FakePhone::start("conn-remote-wifi", Duration::from_millis(220)).await;
    let mut watch = phone.services.follow(Followed::Area(DeviceArea::Network));
    let cmd = DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false });
    let caller = caller_for(&cmd, KernelConnectionClass::Terminal, None, false);

    let result = f
        .state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, cmd)
        .await
        .unwrap();
    assert!(matches!(result, DeviceResult::Wifi { wifi } if !wifi.enabled));
    assert!(!phone.world.0.lock().unwrap().wifi_enabled);
    assert!(phone.revert_file_exists());

    let card = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    assert_eq!(card.card_type(), "card_action");
    assert_eq!(card.title(), Some("Keep Wi-Fi off?"));
    let choice_ids: Vec<&str> = card.choices().iter().map(|c| c.id()).collect();
    assert_eq!(choice_ids, vec!["keep", "revert"]);

    // Do not answer (simulating unreachable phone): auto-revert restores Wi-Fi.
    wait_until(Duration::from_secs(3), || {
        phone.world.0.lock().unwrap().wifi_enabled && !phone.revert_file_exists()
    })
    .await;
    tokio::time::timeout(Duration::from_secs(2), watch.changed())
        .await
        .expect("network panel notified of auto-revert");
    assert!(
        f.state
            .open_kernel_wide_inbox_interactions(&owner)
            .into_iter()
            .all(|(_, _, c)| c.id() != card.id()),
        "confirmation card must close after auto-revert"
    );
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_mobile_data_disable_supports_revert_now_and_keep_changes() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let phone = FakePhone::start("conn-remote-mobile", Duration::from_millis(350)).await;
    let cmd = DeviceCommand::Mobile(MobileCommand::SetDataEnabled { on: false });
    let caller = caller_for(&cmd, KernelConnectionClass::Terminal, None, false);

    // 1) Revert now immediately restores mobile data before the timer expires.
    let res = f
        .state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, cmd.clone())
        .await
        .unwrap();
    assert!(matches!(res, DeviceResult::Mobile { mobile } if !mobile.data_enabled));
    let card = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    assert_eq!(card.title(), Some("Keep mobile data off?"));
    f.state
        .resolve_terminal_runtime_interaction(
            ACCESS_INTERACTION_SCOPE,
            card.id(),
            "revert",
            None,
            Some(&owner),
        )
        .await
        .unwrap();
    wait_until(Duration::from_secs(2), || {
        phone.world.0.lock().unwrap().mobile_autoconnect && !phone.revert_file_exists()
    })
    .await;

    // 2) Keep changes confirms the disable so it stays off past the revert window.
    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, cmd)
        .await
        .unwrap();
    let card2 = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    f.state
        .resolve_terminal_runtime_interaction(
            ACCESS_INTERACTION_SCOPE,
            card2.id(),
            "keep",
            None,
            Some(&owner),
        )
        .await
        .unwrap();
    wait_until(Duration::from_secs(2), || !phone.revert_file_exists()).await;
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(
        !phone.world.0.lock().unwrap().mobile_autoconnect,
        "confirmed mobile data off must stay off after revert window"
    );
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn remote_airplane_mode_enable_auto_reverts_and_restores_all_radios() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let phone = FakePhone::start("conn-remote-airplane", Duration::from_millis(220)).await;
    let cmd = DeviceCommand::Airplane(AirplaneCommand::SetEnabled { enabled: true });
    let caller = caller_for(&cmd, KernelConnectionClass::Terminal, None, false);

    let res = f
        .state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, cmd)
        .await
        .unwrap();
    assert!(matches!(res, DeviceResult::Airplane { airplane } if airplane.enabled));
    {
        let w = phone.world.0.lock().unwrap();
        assert!(!w.wifi_enabled && !w.wwan_enabled && !w.bluetooth_powered);
    }
    let card = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    assert_eq!(card.title(), Some("Keep airplane mode on?"));

    wait_until(Duration::from_secs(3), || {
        let w = phone.world.0.lock().unwrap();
        w.wifi_enabled && w.wwan_enabled && w.bluetooth_powered && !phone.revert_file_exists()
    })
    .await;
    let status = phone
        .services
        .handle(DeviceCommand::Airplane(AirplaneCommand::Status))
        .await
        .unwrap();
    assert!(matches!(status, DeviceResult::Airplane { airplane } if !airplane.enabled));
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sequential_remote_wifi_then_mobile_disable_auto_reverts_both() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let phone = FakePhone::start("conn-remote-both", Duration::from_millis(300)).await;

    let wifi_off = DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false });
    let mobile_off = DeviceCommand::Mobile(MobileCommand::SetDataEnabled { on: false });
    let caller = caller_for(&wifi_off, KernelConnectionClass::Terminal, None, false);

    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, wifi_off)
        .await
        .unwrap();
    let first_card = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    assert_eq!(first_card.title(), Some("Keep Wi-Fi off?"));

    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, mobile_off)
        .await
        .unwrap();
    // Second cut supersedes the first confirmation card and covers both radios.
    let second_card = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some((_, _, card)) = f
                .state
                .open_kernel_wide_inbox_interactions(&owner)
                .into_iter()
                .find(|(_, _, c)| {
                    c.id().starts_with("connectivity-revert-") && c.id() != first_card.id()
                })
            {
                break card;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("merged confirmation card");
    assert_eq!(second_card.title(), Some("Keep connectivity off?"));

    wait_until(Duration::from_secs(3), || {
        let w = phone.world.0.lock().unwrap();
        w.wifi_enabled && w.mobile_autoconnect && !phone.revert_file_exists()
    })
    .await;
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_disable_applies_immediately_without_pre_card_then_auto_reverts() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let phone = FakePhone::start("conn-agent-wifi", Duration::from_millis(220)).await;
    let cmd = DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false });

    // 1) Room/assistant agent acts immediately without any pre-change approval card,
    //    and the post-change revert card still brings Wi-Fi back if unconfirmed.
    let agent_caller = caller_for(
        &cmd,
        KernelConnectionClass::KernelAgent,
        Some("helper-agent"),
        true,
    );
    let result = f
        .state
        .device_request_for_caller_arc(
            Arc::clone(&phone.services),
            &agent_caller,
            true,
            cmd.clone(),
        )
        .await
        .expect("agent connectivity change must apply without pre-change approval card");
    assert!(matches!(result, DeviceResult::Wifi { wifi } if !wifi.enabled));
    assert!(!phone.world.0.lock().unwrap().wifi_enabled);
    let open_cards = f.state.open_kernel_wide_inbox_interactions(&owner);
    assert!(
        !open_cards
            .iter()
            .any(|(_, _, card)| card.id().starts_with("connectivity-approve-")),
        "no pre-change connectivity-approve card may be raised: {open_cards:?}"
    );
    let revert_card = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    assert_eq!(revert_card.title(), Some("Keep Wi-Fi off?"));
    assert!(revert_card
        .message()
        .contains("helper-agent changed connectivity"));

    // Unconfirmed -> auto-reverts Wi-Fi back ON.
    wait_until(Duration::from_secs(3), || {
        phone.world.0.lock().unwrap().wifi_enabled && !phone.revert_file_exists()
    })
    .await;

    // 2) An outside agent the owner did not accept waits for the owner. A no leaves Wi-Fi on; a yes turns it off and arms
    //    the timed auto-revert.
    let external_caller = caller_for(&cmd, KernelConnectionClass::ExternalAgent, None, true);
    for choice in ["deny", "allow"] {
        let answer = async {
            let card = wait_for_card(&f.state, &owner, "connectivity-approve-").await;
            assert_eq!(
                card.title(),
                Some("Allow An external agent to turn off Wi-Fi?")
            );
            answer_approval(&f.state, &owner, &phone, choice).await;
        };
        let (result, ()) = tokio::join!(
            f.state.device_request_for_caller_arc(
                Arc::clone(&phone.services),
                &external_caller,
                true,
                cmd.clone()
            ),
            answer
        );
        if choice == "allow" {
            assert!(matches!(result.unwrap(), DeviceResult::Wifi { wifi } if !wifi.enabled));
            continue;
        }
        let refusal = result.unwrap_err();
        assert!(
            matches!(&refusal, crate::error::DaemonError::MachineRequest { code, .. }
                if code == "connectivity_change_denied"),
            "{refusal:?}"
        );
        assert!(phone.world.0.lock().unwrap().wifi_enabled);
        assert!(!phone.revert_file_exists());
    }
    let revert_card = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    assert_eq!(revert_card.title(), Some("Keep Wi-Fi off?"));
    assert!(revert_card
        .message()
        .contains("An external agent changed connectivity"));

    wait_until(Duration::from_secs(3), || {
        phone.world.0.lock().unwrap().wifi_enabled && !phone.revert_file_exists()
    })
    .await;
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn device_screen_human_disable_applies_immediately_without_revert_and_manual_reenable_cancels_remote_revert(
) {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let phone = FakePhone::start("conn-screen-and-cancel", Duration::from_millis(250)).await;

    // 1) Human on device's own screen disables Wi-Fi: no card, stays off.
    let wifi_off = DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false });
    let screen_caller = caller_for(&wifi_off, KernelConnectionClass::Terminal, None, true);
    f.state
        .device_request_for_caller_arc(
            Arc::clone(&phone.services),
            &screen_caller,
            true,
            wifi_off.clone(),
        )
        .await
        .unwrap();
    assert!(!phone.revert_file_exists());
    assert!(f
        .state
        .open_kernel_wide_inbox_interactions(&owner)
        .is_empty());
    tokio::time::sleep(Duration::from_millis(320)).await;
    assert!(!phone.world.0.lock().unwrap().wifi_enabled);

    // 2) Remote disable while already off is a no-op: no card, no revert file.
    let remote_caller = caller_for(&wifi_off, KernelConnectionClass::Terminal, None, false);
    f.state
        .device_request_for_caller_arc(
            Arc::clone(&phone.services),
            &remote_caller,
            false,
            wifi_off.clone(),
        )
        .await
        .unwrap();
    assert!(!phone.revert_file_exists());
    assert!(f
        .state
        .open_kernel_wide_inbox_interactions(&owner)
        .is_empty());

    // 3) Turn Wi-Fi back on, remotely turn it off (arms card), then manually turn it back on:
    // cancels pending revert and dismisses card cleanly.
    let wifi_on = DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: true });
    f.state
        .device_request_for_caller_arc(
            Arc::clone(&phone.services),
            &screen_caller,
            true,
            wifi_on.clone(),
        )
        .await
        .unwrap();
    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &remote_caller, false, wifi_off)
        .await
        .unwrap();
    let card = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    assert!(phone.revert_file_exists());

    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &screen_caller, true, wifi_on)
        .await
        .unwrap();
    assert!(!phone.revert_file_exists());
    assert!(phone
        .services
        .connectivity_guard()
        .snapshot()
        .await
        .is_none());
    assert!(f
        .state
        .open_kernel_wide_inbox_interactions(&owner)
        .into_iter()
        .all(|(_, _, c)| c.id() != card.id()));
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kernel_restart_recovers_persisted_pending_connectivity_revert() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    // Long revert window so it won't fire before simulated crash/restart.
    let phone = FakePhone::start("conn-restart", Duration::from_secs(60)).await;
    let cmd = DeviceCommand::Airplane(AirplaneCommand::SetEnabled { enabled: true });
    let caller = caller_for(&cmd, KernelConnectionClass::Terminal, None, false);

    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, cmd)
        .await
        .unwrap();
    assert!(phone.revert_file_exists());
    {
        let w = phone.world.0.lock().unwrap();
        assert!(!w.wifi_enabled && !w.wwan_enabled && !w.bluetooth_powered);
    }

    // Simulate a fresh kernel startup on the same settings_dir + D-Bus.
    let restarted = phone.restart_services(Duration::from_secs(60));
    restarted.recover_pending_connectivity_revert().await;

    {
        let w = phone.world.0.lock().unwrap();
        assert!(w.wifi_enabled && w.wwan_enabled && w.bluetooth_powered);
    }
    assert!(!phone.revert_file_exists());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn airplane_off_preserves_pending_mobile_data_revert_when_data_stays_disabled() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let phone = FakePhone::start("conn-airplane-mobile-keep", Duration::from_millis(350)).await;

    let mobile_off = DeviceCommand::Mobile(MobileCommand::SetDataEnabled { on: false });
    let airplane_on = DeviceCommand::Airplane(AirplaneCommand::SetEnabled { enabled: true });
    let airplane_off = DeviceCommand::Airplane(AirplaneCommand::SetEnabled { enabled: false });
    let caller = caller_for(&mobile_off, KernelConnectionClass::Terminal, None, false);

    // 1) Remote turns mobile data off.
    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, mobile_off)
        .await
        .unwrap();
    // 2) Remote turns airplane mode on within the confirmation window.
    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, airplane_on)
        .await
        .unwrap();
    let merged_card = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    assert_eq!(merged_card.title(), Some("Keep connectivity off?"));

    // 3) Remote turns airplane mode off: WWAN radio returns, but mobile data autoconnect is still off.
    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, airplane_off)
        .await
        .unwrap();
    {
        let w = phone.world.0.lock().unwrap();
        assert!(w.wifi_enabled && w.wwan_enabled);
        assert!(
            !w.mobile_autoconnect,
            "turning airplane mode off restores WWAN only, not disabled mobile data autoconnect"
        );
    }
    // The pending mobile-data revert and its confirmation card must remain active.
    let pending = phone
        .services
        .connectivity_guard()
        .snapshot()
        .await
        .expect("mobile data revert must remain pending after airplane mode off");
    assert!(pending.mobile && !pending.airplane);
    assert!(phone.revert_file_exists());
    assert!(
        f.state
            .open_kernel_wide_inbox_interactions(&owner)
            .into_iter()
            .any(|(_, _, card)| card.id() == merged_card.id()),
        "confirmation card must remain open while mobile data revert is still pending"
    );

    // 4) Unconfirmed -> auto-revert restores mobile data autoconnect and clears the revert file.
    wait_until(Duration::from_secs(3), || {
        phone.world.0.lock().unwrap().mobile_autoconnect && !phone.revert_file_exists()
    })
    .await;
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_disable_error_after_radio_write_restores_wifi_and_keeps_recovery_on_retry() {
    crate::test_support::isolated_env_test!();
    let f = fixture();

    // Case A: set_wireless_enabled(false) succeeds, follow-up status read fails -> immediate
    // rollback restores Wi-Fi back ON before returning the error.
    let phone = FakePhone::start("conn-partial-immediate", Duration::from_millis(250)).await;
    phone.world.0.lock().unwrap().fail_get_devices_when_wifi_off = true;
    let wifi_off = DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false });
    let caller = caller_for(&wifi_off, KernelConnectionClass::Terminal, None, false);

    let err = f
        .state
        .device_request_for_caller_arc(
            Arc::clone(&phone.services),
            &caller,
            false,
            wifi_off.clone(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        crate::error::DaemonError::MachineRequest { .. }
    ));
    assert!(
        phone.world.0.lock().unwrap().wifi_enabled,
        "Wi-Fi must be restored immediately after a partial disable error"
    );
    assert!(!phone.revert_file_exists());

    // Case B: immediate restore retries also fail transiently -> durable revert file stays on
    // disk and background recovery timer restores Wi-Fi once NetworkManager accepts writes again.
    let phone_retry = FakePhone::start("conn-partial-retry", Duration::from_millis(220)).await;
    {
        let mut w = phone_retry.world.0.lock().unwrap();
        w.fail_get_devices_when_wifi_off = true;
        // 3 immediate rollback attempts fail; the 4th attempt (from the background timer) succeeds.
        w.refuse_wifi_enable_attempts = 3;
    }
    let err = f
        .state
        .device_request_for_caller_arc(Arc::clone(&phone_retry.services), &caller, false, wifi_off)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        crate::error::DaemonError::MachineRequest { .. }
    ));
    assert!(
        !phone_retry.world.0.lock().unwrap().wifi_enabled,
        "radio is temporarily still off after 3 refused rollback attempts"
    );
    assert!(
        phone_retry.revert_file_exists(),
        "durable revert file must remain on disk until recovery succeeds"
    );

    // Background recovery timer fires and restores Wi-Fi once the transient refusal clears.
    wait_until(Duration::from_secs(3), || {
        phone_retry.world.0.lock().unwrap().wifi_enabled && !phone_retry.revert_file_exists()
    })
    .await;
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rollback_after_failed_cut_persists_current_guard_state_not_stale_previous() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let phone = FakePhone::start("conn-rollback-current", Duration::from_secs(30)).await;

    // 1) Cut #1: remote disables Wi-Fi (arms pending `{ wifi: true }`).
    let wifi_off = DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false });
    let caller = caller_for(&wifi_off, KernelConnectionClass::Terminal, None, false);
    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, wifi_off)
        .await
        .unwrap();
    let card1 = wait_for_card(&f.state, &owner, "connectivity-revert-").await;
    assert!(phone.revert_file_exists());

    // 2) Cut #2: remote disables mobile data, paused inside D-Bus before failing.
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    phone.world.0.lock().unwrap().pause_and_fail_mobile_update =
        Some((Arc::clone(&entered), Arc::clone(&release)));
    let mobile_off = DeviceCommand::Mobile(MobileCommand::SetDataEnabled { on: false });
    let state_cut2 = f.state.clone();
    let services_cut2 = Arc::clone(&phone.services);
    let caller_cut2 = caller.clone();
    let cut2 = tokio::spawn(async move {
        state_cut2
            .device_request_for_caller_arc(services_cut2, &caller_cut2, false, mobile_off)
            .await
    });

    // Wait until Cut #2 has snapshotted pre-call state and entered D-Bus.
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .expect("cut #2 entered mobile D-Bus update");

    // 3) Owner confirms Cut #1 ("keep") while Cut #2 is in flight.
    f.state
        .resolve_terminal_runtime_interaction(
            ACCESS_INTERACTION_SCOPE,
            card1.id(),
            "keep",
            None,
            Some(&owner),
        )
        .await
        .unwrap();
    wait_until(Duration::from_secs(2), || !phone.revert_file_exists()).await;

    // 4) Release Cut #2 so it fails and runs rollback. Rollback must sync current guard state
    // (empty) rather than resurrecting stale pre-call `previous` (`wifi: true`).
    release.notify_one();
    let cut2_err = cut2.await.unwrap().unwrap_err();
    assert!(matches!(
        cut2_err,
        crate::error::DaemonError::MachineRequest { .. }
    ));
    assert!(
        !phone.revert_file_exists(),
        "rollback after confirmed cut #1 must not resurrect connectivity-revert.json"
    );

    // 5) Simulated restart must respect the confirmed Keep changes and leave Wi-Fi off.
    let restarted = phone.restart_services(Duration::from_secs(30));
    restarted.recover_pending_connectivity_revert().await;
    assert!(
        !phone.world.0.lock().unwrap().wifi_enabled,
        "startup recovery must not undo an owner-confirmed Keep changes decision"
    );
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_revert_keeps_retrying_with_bounded_backoff_until_radio_recovers_without_restart() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let phone = FakePhone::start("conn-bounded-retry", Duration::from_millis(180)).await;
    // Refuse 5 enable attempts: exhausts the initial 3-attempt burst (leaving 2 refusals), then
    // succeeds during the bounded-backoff retry loop without any kernel restart.
    phone.world.0.lock().unwrap().refuse_wifi_enable_attempts = 5;

    let wifi_off = DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false });
    let caller = caller_for(&wifi_off, KernelConnectionClass::Terminal, None, false);
    f.state
        .device_request_for_caller_arc(Arc::clone(&phone.services), &caller, false, wifi_off)
        .await
        .unwrap();
    assert!(!phone.world.0.lock().unwrap().wifi_enabled);
    assert!(phone.revert_file_exists());

    // Without answering or restarting, bounded retries restore Wi-Fi and clean up the revert file.
    wait_until(Duration::from_secs(4), || {
        phone.world.0.lock().unwrap().wifi_enabled && !phone.revert_file_exists()
    })
    .await;
    assert_eq!(phone.world.0.lock().unwrap().refuse_wifi_enable_attempts, 0);
    assert!(phone
        .services
        .connectivity_guard()
        .snapshot()
        .await
        .is_none());
    f.state.shutdown_cleanup().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wifi_disable_respects_caller_rights_and_reverts_after_the_caller_disconnects() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let agent_id = f.request.target_agent_id.clone().expect("fixture agent");
    let phone = FakePhone::start("conn-person-asked", Duration::from_millis(220)).await;
    let cmd = DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false });

    {
        let mut app = f.app.lock().await;
        let turn = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            &f.request.attachment_id,
            &agent_id,
            "turn off Wi-Fi",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(&f.request.session_id, turn, false)
            .unwrap();
    }
    let guest_agent_id = {
        let mut app = f.app.lock().await;
        let mut req =
            crate::agent::CreateAgentRequest::new(f.request.session_id.clone(), "dev-stub");
        req.alias = Some("guest-conn-agent".to_string());
        req.owner_user_id = "guest-user".to_string();
        req.works_for_a_guest = false;
        let guest_agent = app.spawn_agent(req).unwrap();
        let turn = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            &f.request.attachment_id,
            guest_agent.id(),
            "turn off Wi-Fi",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(&f.request.session_id, turn, false)
            .unwrap();
        guest_agent.id().to_string()
    };
    let auto_agent_id = {
        let mut app = f.app.lock().await;
        let mut req =
            crate::agent::CreateAgentRequest::new(f.request.session_id.clone(), "dev-stub");
        req.alias = Some("auto-conn-agent".to_string());
        req.owner_user_id = owner.clone();
        let auto_agent = app.spawn_agent(req).unwrap();
        let mut turn = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            &f.request.attachment_id,
            auto_agent.id(),
            "scheduled wake",
            crate::session::PromptStatus::Queued,
        );
        turn.mark_not_the_persons();
        app.prompt_owner_submit_prepared_prompt(&f.request.session_id, turn, false)
            .unwrap();
        auto_agent.id().to_string()
    };

    let assert_no_approval = || {
        assert!(f
            .state
            .open_kernel_wide_inbox_interactions(&owner)
            .into_iter()
            .all(|(_, _, card)| !card.id().starts_with("connectivity-approve-")));
    };
    // A guest cannot use the owner's prompt as authorization. An outside
    // caller cannot borrow that authority by naming the owner's agent.
    for (class, id, user) in [
        (
            KernelConnectionClass::KernelAgent,
            &guest_agent_id,
            "guest-user",
        ),
        (
            KernelConnectionClass::ExternalAgent,
            &agent_id,
            "outside-user",
        ),
    ] {
        let mut caller = caller_for(&cmd, class, Some(id), false);
        caller.caller.user_id = Some(user.to_owned());
        let refusal = tokio::time::timeout(
            Duration::from_secs(3),
            f.state.device_request_for_caller_arc(
                Arc::clone(&phone.services),
                &caller,
                false,
                cmd.clone(),
            ),
        )
        .await
        .expect("permission checks must not await a card")
        .unwrap_err();
        assert!(
            matches!(&refusal, crate::error::DaemonError::MachineRequest {code, message}
            if code == "device_permission_denied" && message == "Only the machine owner can manage Wi-Fi."),
            "{refusal:?}"
        );
        assert_no_approval();
        assert!(phone.world.0.lock().unwrap().wifi_enabled);
        assert!(!phone.revert_file_exists());
    }

    // Both an explicit request and an autonomous turn are authorized
    // when the agent acts for the owner. The kernel must restore the radio
    // even if the caller disappears before receiving the result.
    for id in [&agent_id, &auto_agent_id] {
        let mut caller = caller_for(&cmd, KernelConnectionClass::KernelAgent, Some(id), false);
        caller.caller.user_id = Some(owner.clone());
        let (reply, receiver) = tokio::sync::oneshot::channel();
        phone.world.0.lock().unwrap().wifi_caller = Some(receiver);
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            f.state.device_request_for_caller_arc(
                Arc::clone(&phone.services),
                &caller,
                false,
                cmd.clone(),
            ),
        )
        .await
        .expect("the request must not await approval")
        .unwrap();
        let undelivered = reply
            .send(result)
            .expect_err("radio write must disconnect the caller");
        assert!(matches!(undelivered, DeviceResult::Wifi { wifi } if !wifi.enabled));
        assert_no_approval();
        assert!(!phone.world.0.lock().unwrap().wifi_enabled);
        wait_until(Duration::from_secs(3), || {
            phone.world.0.lock().unwrap().wifi_enabled && !phone.revert_file_exists()
        })
        .await;
    }
    f.state.shutdown_cleanup().await.unwrap();
}

/// What a guest writes never carries the owner's consent: the owner's own agent, working on a
/// guest's words, waits for the owner before each connectivity change. The owner's words do not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_guests_words_wait_for_the_owner_before_each_connectivity_change_and_the_owners_do_not() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let agent_id = f.request.target_agent_id.clone().expect("fixture agent");
    let phone = FakePhone::start("conn-guest-words", Duration::from_millis(220)).await;
    {
        let mut app = f.app.lock().await;
        let turn = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            &f.request.attachment_id,
            &agent_id,
            "go offline",
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(&f.request.session_id, turn, false)
            .unwrap();
    }
    let changes = [
        DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false }),
        DeviceCommand::Mobile(MobileCommand::SetDataEnabled { on: false }),
        DeviceCommand::Airplane(AirplaneCommand::SetEnabled { enabled: true }),
    ];
    let request = |command: &DeviceCommand, forwarded: Option<bool>| {
        let mut caller = caller_for(
            command,
            KernelConnectionClass::KernelAgent,
            Some(&agent_id),
            false,
        );
        caller.caller.user_id = Some(owner.clone());
        if let Some(person_asked) = forwarded {
            caller.caller.metaagent_id = None;
            caller.forwarded_for_agent = Some(crate::runtime::command::ForwardedAgent::InChariox {
                kernel: "kernel-laptop".into(),
                grant_id: "reach:run-1".into(),
                person_asked,
                owners_consent: None,
            });
        }
        let (state, services, command) = (
            f.state.clone(),
            Arc::clone(&phone.services),
            command.clone(),
        );
        async move {
            state
                .device_request_for_caller_arc(services, &caller, false, command)
                .await
        }
    };
    let all_on = || {
        let world = phone.world.0.lock().unwrap();
        world.wifi_enabled && world.wwan_enabled && world.mobile_autoconnect
    };

    // The owner's words here, and the owner's agent on another of the owner's machines: at once.
    // Such a machine does not always say who asked, and that brings no question.
    for change in &changes {
        for forwarded in [None, Some(true), Some(false)] {
            tokio::time::timeout(Duration::from_secs(3), request(change, forwarded))
                .await
                .expect("the owner's agent must not wait for a card")
                .unwrap();
            assert!(!all_on(), "{change:?}");
            wait_until(Duration::from_secs(3), || {
                all_on() && !phone.revert_file_exists()
            })
            .await;
        }
    }

    // A guest writes into the same turn.
    f.state
        .note_someone_writes(
            &f.request.session_id,
            &agent_id,
            Ok((crate::session::PromptWriter::Guest, None)),
        )
        .unwrap();
    for change in &changes {
        let (result, ()) = tokio::join!(
            request(change, None),
            answer_approval(&f.state, &owner, &phone, "deny")
        );
        let refusal = result.unwrap_err();
        assert!(
            matches!(&refusal, crate::error::DaemonError::MachineRequest { code, .. }
                if code == "connectivity_change_denied"),
            "{refusal:?}"
        );
        assert!(all_on(), "{change:?}");
        assert!(!phone.revert_file_exists());
    }
    f.state.shutdown_cleanup().await.unwrap();
}

/// Row 2776: an outside agent changes connectivity for the owner while the owner accepts it. The
/// radio still comes back by itself. Afterwards the owner is asked first.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_accepted_outside_agent_changes_connectivity_at_once_until_the_owner_takes_that_back() {
    crate::test_support::isolated_env_test!();
    let f = fixture();
    let owner = f.state.owned.config_projection.local_owner_user_id();
    let grant = f.state.insert_access_grant_for_test(&f.request.session_id);
    let phone = FakePhone::start("conn-accepted-outside", Duration::from_millis(220)).await;
    let changes = [
        DeviceCommand::Wifi(WifiCommand::SetEnabled { enabled: false }),
        DeviceCommand::Mobile(MobileCommand::SetDataEnabled { on: false }),
        DeviceCommand::Airplane(AirplaneCommand::SetEnabled { enabled: true }),
    ];
    let request = |command: &DeviceCommand| {
        let mut caller = caller_for(command, KernelConnectionClass::ExternalAgent, None, true);
        caller.caller.caller_id = grant.clone();
        caller.caller.user_id = Some(owner.clone());
        let (state, services, command) = (
            f.state.clone(),
            Arc::clone(&phone.services),
            command.clone(),
        );
        async move {
            state
                .device_request_for_caller_arc(services, &caller, true, command)
                .await
        }
    };
    let all_on = || {
        let world = phone.world.0.lock().unwrap();
        world.wifi_enabled && world.wwan_enabled && world.mobile_autoconnect
    };
    for change in &changes {
        tokio::time::timeout(Duration::from_secs(3), request(change))
            .await
            .expect("an accepted outside agent must not wait for a card")
            .unwrap();
        assert!(!all_on(), "{change:?}");
        wait_until(Duration::from_secs(3), || {
            all_on() && !phone.revert_file_exists()
        })
        .await;
    }
    f.state
        .revoke_kernel_access(Some(&owner), Some(&grant), "test_done")
        .unwrap();
    for change in &changes {
        let (result, ()) = tokio::join!(
            request(change),
            answer_approval(&f.state, &owner, &phone, "deny")
        );
        result.unwrap_err();
        assert!(all_on(), "{change:?}");
    }
    f.state.shutdown_cleanup().await.unwrap();
}
