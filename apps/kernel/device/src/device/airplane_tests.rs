//! Exercise the wire commands against both owners on one private system bus.
use super::test_bus::PrivateBus;
use super::*;
use crate::test_support::TestTempDir;
use serde_json::json;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Switches {
    wifi: bool,
    mobile: bool,
    bluetooth: bool,
    refuse_wifi: bool,
}

struct Manager(Arc<Mutex<Switches>>);
#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl Manager {
    #[zbus(property)]
    fn wireless_enabled(&self) -> bool {
        self.0.lock().unwrap().wifi
    }
    #[zbus(property)]
    fn set_wireless_enabled(&mut self, enabled: bool) -> zbus::fdo::Result<()> {
        let mut state = self.0.lock().unwrap();
        if state.refuse_wifi {
            return Err(zbus::fdo::Error::Failed("Wi-Fi switch is busy".into()));
        }
        state.wifi = enabled;
        Ok(())
    }
    #[zbus(property)]
    fn wwan_enabled(&self) -> bool {
        self.0.lock().unwrap().mobile
    }
    #[zbus(property)]
    fn set_wwan_enabled(&mut self, enabled: bool) {
        self.0.lock().unwrap().mobile = enabled;
    }
}

struct Adapter(Arc<Mutex<Switches>>);
#[zbus::interface(name = "org.bluez.Adapter1")]
impl Adapter {
    #[zbus(property)]
    fn powered(&self) -> bool {
        self.0.lock().unwrap().bluetooth
    }
    #[zbus(property)]
    fn set_powered(&mut self, powered: bool) {
        self.0.lock().unwrap().bluetooth = powered;
    }
}

async fn set(phone: &DeviceServices, enabled: bool) -> Result<serde_json::Value, DaemonError> {
    let command =
        serde_json::from_value(json!({"op":"airplane","action":"set_enabled","enabled":enabled}))
            .unwrap();
    Ok(serde_json::to_value(phone.handle(command).await?).unwrap()["airplane"].clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn airplane_restores_each_switch_across_a_restart_and_rolls_back_a_refusal() {
    let temp = TestTempDir::new("airplane-switches");
    let bus = PrivateBus::start(temp.path(), "system");
    let state = Arc::new(Mutex::new(Switches {
        wifi: true,
        mobile: false,
        bluetooth: true,
        refuse_wifi: true,
    }));
    let nm = bus.serve(NETWORK.0).await;
    nm.object_server()
        .at("/org/freedesktop/NetworkManager", Manager(state.clone()))
        .await
        .unwrap();
    let bluez = bus.serve(BLUETOOTH.0).await;
    bluez
        .object_server()
        .at("/", zbus::fdo::ObjectManager)
        .await
        .unwrap();
    bluez
        .object_server()
        .at("/org/bluez/hci0", Adapter(state.clone()))
        .await
        .unwrap();
    let phone = DeviceServices::new(bus.environment(temp.path()));
    assert!(set(&phone, true).await.is_err());
    assert!(state.lock().unwrap().bluetooth);
    state.lock().unwrap().refuse_wifi = false;
    let mut watch = phone.follow(Followed::Area(DeviceArea::Airplane));
    let off = json!({"wifi":false,"mobile":false,"bluetooth":false,"enabled":true});
    assert_eq!(set(&phone, true).await.unwrap(), off);
    tokio::time::timeout(std::time::Duration::from_secs(5), watch.changed())
        .await
        .unwrap();
    assert_eq!(set(&phone, true).await.unwrap(), off);
    drop(watch);
    drop(phone);
    let phone = DeviceServices::new(bus.environment(temp.path()));
    let status = serde_json::from_value(json!({"op":"airplane","action":"status"})).unwrap();
    assert_eq!(
        serde_json::to_value(phone.handle(status).await.unwrap()).unwrap()["airplane"],
        off
    );
    assert_eq!(
        set(&phone, false).await.unwrap(),
        json!({"wifi":true,"mobile":false,"bluetooth":true,"enabled":false})
    );
    {
        let mut switches = state.lock().unwrap();
        assert!(switches.wifi && switches.bluetooth && !switches.mobile);
        switches.mobile = true;
        switches.bluetooth = false;
    }
    assert_eq!(set(&phone, true).await.unwrap(), off);
    assert_eq!(
        set(&phone, false).await.unwrap(),
        json!({"wifi":true,"mobile":true,"bluetooth":false,"enabled":false})
    );
}
