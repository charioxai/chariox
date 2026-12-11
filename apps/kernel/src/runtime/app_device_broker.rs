//! Kernel-brokered device service access for sandboxed v2 Apps declaring `capabilities.device`.
//! Enforces the App's approved `DeviceArea` allowlist before dispatching through `KernelRuntimeState::device_request`.
use super::app_event_routing_broker::RoutingHostSlot;
use crate::local::{DeviceArea, DeviceCommand, DeviceResult};
use chariox_app_package::DeviceAccess;
use chariox_app_runtime::{wire::RemoteError, worker_peer::BrokerRequest};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Clone)]
pub(crate) struct AppDeviceBroker {
    allowed_areas: BTreeSet<DeviceArea>,
    host: RoutingHostSlot,
}

impl AppDeviceBroker {
    pub(crate) fn new(access: Option<DeviceAccess>, host: RoutingHostSlot) -> Self {
        let allowed_areas = access
            .map(|a| a.areas.iter().filter_map(|name| parse_area(name)).collect())
            .unwrap_or_default();
        Self {
            allowed_areas,
            host,
        }
    }

    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        if request.method != "device.call" {
            return Err(RemoteError {
                code: "METHOD_UNAVAILABLE".into(),
                message: "Unknown device broker method".into(),
                retryable: Some(false),
            });
        }
        if self.allowed_areas.is_empty() {
            return Err(RemoteError {
                code: "CAPABILITY_REQUIRED".into(),
                message: "This App does not declare the device capability".into(),
                retryable: Some(false),
            });
        }
        let command: DeviceCommand =
            serde_json::from_value(request.params).map_err(|_| RemoteError {
                code: "INVALID_ARGUMENT".into(),
                message: "Invalid device command parameters".into(),
                retryable: Some(false),
            })?;
        if let Some(area) = command.area() {
            if !self.allowed_areas.contains(&area) {
                return Err(RemoteError {
                    code: "CAPABILITY_REQUIRED".into(),
                    message: "This App is not permitted to access that device area".into(),
                    retryable: Some(false),
                });
            }
        }
        let host = self.host.get().ok_or_else(|| RemoteError {
            code: "UNAVAILABLE".into(),
            message: "Device services are not attached to this kernel runtime".into(),
            retryable: Some(true),
        })?;
        let result = host.state.device_request(command).await.map_err(|error| {
            let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
            RemoteError {
                code: mapped.code.to_uppercase(),
                message: mapped.message,
                retryable: Some(mapped.code == "device_timed_out"),
            }
        })?;
        let filtered = match result {
            DeviceResult::Areas { areas } => DeviceResult::Areas {
                areas: areas
                    .into_iter()
                    .filter(|entry| self.allowed_areas.contains(&entry.area))
                    .collect(),
            },
            other => other,
        };
        serde_json::to_value(filtered).map_err(|_| RemoteError {
            code: "INTERNAL".into(),
            message: "Failed to serialize device result".into(),
            retryable: Some(false),
        })
    }
}

fn parse_area(name: &str) -> Option<DeviceArea> {
    match name {
        "network" => Some(DeviceArea::Network),
        "bluetooth" => Some(DeviceArea::Bluetooth),
        "modem" => Some(DeviceArea::Modem),
        "sound" => Some(DeviceArea::Sound),
        "display" => Some(DeviceArea::Display),
        "power" => Some(DeviceArea::Power),
        "contacts" => Some(DeviceArea::Contacts),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_slot() -> RoutingHostSlot {
        RoutingHostSlot::default()
    }

    fn request(method: &str, params: Value) -> BrokerRequest {
        let (_signal, cancellation) =
            chariox_app_runtime::worker_peer::BrokerCancellation::fixture();
        BrokerRequest {
            id: "call".into(),
            method: method.into(),
            params,
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(30),
            cancellation,
            callers: vec![],
            open_calls: vec![],
        }
    }

    #[tokio::test]
    async fn refuses_without_device_capability() {
        let broker = AppDeviceBroker::new(None, empty_slot());
        let err = broker
            .dispatch(request(
                "device.call",
                serde_json::json!({"op": "messaging", "action": "list"}),
            ))
            .await
            .unwrap_err();
        assert_eq!(err.code, "CAPABILITY_REQUIRED");
    }

    #[tokio::test]
    async fn refuses_unapproved_device_area() {
        let broker = AppDeviceBroker::new(
            Some(DeviceAccess {
                areas: vec!["contacts".into()],
            }),
            empty_slot(),
        );
        let err = broker
            .dispatch(request(
                "device.call",
                serde_json::json!({"op": "messaging", "action": "list"}),
            ))
            .await
            .unwrap_err();
        assert_eq!(err.code, "CAPABILITY_REQUIRED");
    }

    #[tokio::test]
    async fn allows_approved_modem_area_and_checks_host_attachment() {
        let broker = AppDeviceBroker::new(
            Some(DeviceAccess {
                areas: vec!["modem".into(), "contacts".into()],
            }),
            empty_slot(),
        );
        let err = broker
            .dispatch(request(
                "device.call",
                serde_json::json!({"op": "messaging", "action": "list"}),
            ))
            .await
            .unwrap_err();
        // Passed capability & argument checks; only fails because test slot has no attached host.
        assert_eq!(err.code, "UNAVAILABLE");
    }
}
