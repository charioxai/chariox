use crate::error::DaemonError;
use crate::local::{DeviceCommand, DeviceRequest, LocationCommand as L};
use serde_json::{json, Value};

pub(crate) fn command_request(tokens: &[String]) -> Option<Result<Value, DaemonError>> {
    if tokens.first()?.as_str() != "location" {
        return None;
    }
    let invalid = || {
        crate::runtime::kernel_access::error(
            "Use location status, current, start <seconds>, summary, track [offset] or stop.",
        )
    };
    Some((|| {
        let command = match &tokens[1..] {
            [a] if a == "status" => L::Status {},
            [a] if a == "summary" => L::Summary {},
            [a] if a == "current" => L::Current {},
            [a, n] if a == "start" => L::Start {
                interval_s: n
                    .parse()
                    .ok()
                    .filter(|v| (1..=3600).contains(v))
                    .ok_or_else(invalid)?,
            },
            [a] if a == "track" => L::Track { offset: 0 },
            [a, n] if a == "track" => L::Track {
                offset: n.parse().map_err(|_| invalid())?,
            },
            [a] if a == "stop" => L::Stop {},
            _ => return Err(invalid()),
        };
        let request = DeviceRequest {
            command: DeviceCommand::Location(command),
        };
        Ok(json!({"request":{"Device":request}}))
    })())
}

// The device protocol uses fixed point. Give the agent ordinary signed decimal degrees.
pub(crate) fn decimal_degrees(payload: &mut Value) {
    if let Some(points) = payload
        .pointer_mut("/Device/result/location/points")
        .and_then(Value::as_array_mut)
    {
        for point in points.iter_mut().filter_map(Value::as_object_mut) {
            for axis in ["latitude", "longitude"] {
                if let Some(value) = point.remove(&format!("{axis}_e7")).and_then(|v| v.as_i64()) {
                    point.insert(axis.to_owned(), json!(value as f64 / 1e7));
                }
            }
        }
    }
}

#[test]
fn location_only_accepts_local_requests_with_a_valid_interval() {
    let parse = |s: &str| {
        command_request(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).unwrap()
    };
    let mut fix = json!({"Device":{"result":{"location":{"points":[{"latitude_e7":12500000,"longitude_e7":-22500000}]}}}});
    decimal_degrees(&mut fix);
    assert_eq!(
        fix["Device"]["result"]["location"]["points"][0],
        json!({"latitude":1.25, "longitude":-2.25})
    );
    assert!(parse("location set_agents true").is_err());
    assert!(parse("location set_enabled true").is_err());
    assert!(parse("location start 0").is_err());
    assert!(parse("location current all").is_err());
    assert_eq!(
        parse("location start 5").unwrap()["request"]["Device"]["command"],
        json!({"op":"location","action":"start","interval_s":5})
    );
}
