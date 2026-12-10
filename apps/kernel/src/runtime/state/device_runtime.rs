//! Device requests; the device services own the buses and the Linux services behind each area.
use super::*;
use crate::local::{DeviceCommand, DeviceResult};

impl KernelRuntimeState {
    pub(crate) async fn device_request(&self, command: DeviceCommand) -> DeviceResult {
        self.owned.device.handle(command).await
    }
}
