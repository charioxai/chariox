//! Translate the discoverable Wi-Fi action to the same owner request as Settings.
use super::RuntimeToolSpec;
use crate::error::DaemonError;
use crate::local::{DeviceCommand, DeviceRequest, KernelTarget, WifiCommand};
use serde_json::{json, Value};

pub(crate) const NAME: &str = "chariox.device.wifi";

pub(crate) fn spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: NAME.into(),
        description: "Manage Wi-Fi on one machine. Connect by SSID. Its Vault supplies the password or asks the owner privately.".into(),
        input_schema: json!({
            "type":"object", "required":["action"], "additionalProperties":false,
            "properties":{
                "kernel":{"type":"string","description":"One machine name or ID. Omit for this machine."},
                "action":{"enum":["status","scan","connect","forget","set_enabled"],"type":"string"},
                "ssid":{"type":"string","description":"Scanned network name for connect or forget."},
                "password_ref":{"type":"string","description":"Optional ID of a saved password for this network."},
                "request_password":{"type":"boolean","description":"Ask the owner to correct a rejected password."},
                "enabled":{"type":"boolean","description":"Required for set_enabled."}
            }
        }),
    }
}

pub(crate) fn request(mut arguments: Value) -> Result<Value, DaemonError> {
    let invalid = || {
        crate::runtime::kernel_access::error(
            "Choose one machine and a Wi-Fi action. Use the scanned SSID for connect or forget. Never supply a password."
        )
    };
    let kernel = arguments
        .as_object_mut()
        .ok_or_else(invalid)?
        .remove("kernel");
    let wifi: WifiCommand = serde_json::from_value(arguments).map_err(|_| invalid())?;
    if let WifiCommand::Connect {
        password_ref: Some(id),
        ..
    } = &wifi
    {
        if id.trim().is_empty() {
            return Err(invalid());
        }
    }
    let request = DeviceRequest {
        command: DeviceCommand::Wifi(wifi),
    };
    let mut args = json!({"request":{"Device": request}});
    if let Some(value) = kernel {
        let name = value
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(invalid)?;
        if !matches!(
            serde_json::from_value::<KernelTarget>(json!(name)),
            Ok(KernelTarget::One(_))
        ) {
            return Err(invalid());
        }
        args["kernel"] = json!(name);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wifi_action_targets_only_one_machine_with_a_typed_device_request() {
        let args = request(json!({"kernel":"phone","action":"connect","ssid":"Home"})).unwrap();
        assert_eq!(
            args,
            json!({"kernel":"phone","request":{"Device":{"command":{"op":"wifi","action":"connect","ssid":"Home"}}}})
        );
        let correction =
            json!({"action":"connect","ssid":"Home","password_ref":"id","request_password":true});
        let change = request(correction).unwrap();
        let command = &change["request"]["Device"]["command"];
        assert_eq!(command["password_ref"], "id");
        assert_eq!(command["request_password"], true);
        for input in [
            json!({"action":"connect","ssid":"Home","password":"synthetic"}),
            json!({"action":"connect","ssid":"Home","password_ref":" ","request_password":true}),
            json!({"action":"connect","ssid":"Home","password_ref":"id","request_password":true,"password":"synthetic"}),
            json!({"action":"forget","ssid":"Home","kernel":"all"}),
            json!({"action":"scan","kernel":["one","two"]}),
            json!({"action":"status","kernel":"  "}),
            json!({"action":"forget"}),
        ] {
            assert!(request(input).is_err());
        }
    }
}
