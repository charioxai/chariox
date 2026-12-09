//! Protocol 1025 SDK calls (`schedules.*`): an App whose signed manifest
//! declares `capabilities.schedules` registers, lists, and removes durable
//! cadence schedules against its own declared incoming events within its
//! signed schedule cap.
//!
//! - `schedules.upsert_schedule {scheduleId, eventName, spec, enabled?, attestationRef?}`
//! - `schedules.remove_schedule {scheduleId}`
//! - `schedules.list_schedules {}`
use super::app_event_routing_broker::RoutingHostSlot;
use super::app_operation_budget::AppOperationBudget;
use super::app_scheduled_events_runtime::AppScheduledEventError;
use chariox_app_package::ScheduleAccess;
use chariox_app_runtime::scheduled_events::{
    EventScheduleRecord, ScheduleSpec, ScheduledEventError, UpsertScheduleRequest,
};
use chariox_app_runtime::{wire::RemoteError, worker_peer::BrokerRequest};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Clone)]
pub(crate) struct AppSchedulesBroker {
    owner: String,
    installation: String,
    declared: Option<ScheduleAccess>,
    host: RoutingHostSlot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpsertSchedule {
    schedule_id: String,
    event_name: String,
    spec: ScheduleSpec,
    #[serde(default = "default_enabled")]
    enabled: bool,
    attestation_ref: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RemoveSchedule {
    schedule_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListSchedules {}

fn default_enabled() -> bool {
    true
}

fn schedule_json(record: &EventScheduleRecord) -> Value {
    json!({
        "scheduleId": record.schedule_id,
        "eventName": record.event_name,
        "enabled": record.enabled,
        "nextFireAtMs": record.next_fire_at_ms,
    })
}

impl AppSchedulesBroker {
    pub(crate) fn new(
        owner: String,
        installation: String,
        declared: Option<ScheduleAccess>,
        host: RoutingHostSlot,
    ) -> Self {
        Self {
            owner,
            installation,
            declared,
            host,
        }
    }

    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        let budget = AppOperationBudget::from_broker(&request);
        budget
            .check()
            .map_err(|_| error("APP_OPERATION_STOPPED", false))?;
        let declared = self
            .declared
            .as_ref()
            .ok_or_else(|| error("METHOD_UNAVAILABLE", false))?;
        let host = self
            .host
            .get()
            .ok_or_else(|| error("CONNECTION_UNAVAILABLE", true))?;
        match request.method.as_str() {
            "schedules.upsert_schedule" => {
                let input: UpsertSchedule = serde_json::from_value(request.params)
                    .map_err(|_| error("INVALID_ARGUMENT", false))?;
                if !declared
                    .incoming
                    .iter()
                    .any(|name| name == &input.event_name)
                {
                    return Err(error("EVENT_NOT_DECLARED", false));
                }
                let manifest_cap = usize::try_from(declared.max_schedules).unwrap_or(usize::MAX);
                let now_ms = crate::session::unix_epoch_ms() as i64;
                let run = host.state.register_app_schedule_with_limit(
                    UpsertScheduleRequest {
                        owner_id: self.owner.clone(),
                        installation_id: self.installation.clone(),
                        schedule_id: input.schedule_id,
                        event_name: input.event_name,
                        spec: input.spec,
                        enabled: input.enabled,
                        attestation_ref: input.attestation_ref,
                    },
                    Some(manifest_cap),
                    now_ms,
                );
                let record = match tokio::time::timeout_at(request.deadline, run).await {
                    Ok(result) => result.map_err(map_error)?,
                    Err(_) => return Err(error("APP_OPERATION_STOPPED", false)),
                };
                Ok(schedule_json(&record))
            }
            "schedules.remove_schedule" => {
                let input: RemoveSchedule = serde_json::from_value(request.params)
                    .map_err(|_| error("INVALID_ARGUMENT", false))?;
                let run = host.state.remove_app_schedule(
                    &self.owner,
                    &self.installation,
                    &input.schedule_id,
                );
                match tokio::time::timeout_at(request.deadline, run).await {
                    Ok(result) => result.map_err(map_error)?,
                    Err(_) => return Err(error("APP_OPERATION_STOPPED", false)),
                }
                Ok(json!({}))
            }
            "schedules.list_schedules" => {
                let _input: ListSchedules = serde_json::from_value(request.params)
                    .map_err(|_| error("INVALID_ARGUMENT", false))?;
                let run = host
                    .state
                    .list_app_schedules(&self.owner, &self.installation);
                let records = match tokio::time::timeout_at(request.deadline, run).await {
                    Ok(result) => result.map_err(map_error)?,
                    Err(_) => return Err(error("APP_OPERATION_STOPPED", false)),
                };
                let items: Vec<Value> = records.iter().map(schedule_json).collect();
                Ok(json!({ "schedules": items }))
            }
            _ => Err(error("METHOD_UNAVAILABLE", false)),
        }
    }
}

pub(crate) fn map_error(err: AppScheduledEventError) -> RemoteError {
    match err {
        AppScheduledEventError::UndeclaredEvent(_) => error("EVENT_NOT_DECLARED", false),
        AppScheduledEventError::IncompatibleEventSchema(_) => {
            error("INCOMPATIBLE_EVENT_SCHEMA", false)
        }
        AppScheduledEventError::RouteConflict(_) => error("ROUTE_EXISTS", false),
        AppScheduledEventError::ConnectionNotGranted => error("CONNECTION_NOT_GRANTED", false),
        AppScheduledEventError::Routing(code) => error(code, code == "CONNECTION_UNAVAILABLE"),
        AppScheduledEventError::Scheduled(sched_err) => error(
            sched_err.code(),
            matches!(sched_err, ScheduledEventError::Database(_)),
        ),
        AppScheduledEventError::State(_) => error("STORAGE_UNAVAILABLE", true),
        AppScheduledEventError::Inbox(_) => error("STORAGE_UNAVAILABLE", true),
        AppScheduledEventError::InstallationNotActive => error("INSTALLATION_NOT_ACTIVE", false),
    }
}

fn error(code: &str, retryable: bool) -> RemoteError {
    RemoteError {
        code: code.into(),
        message: code.to_ascii_lowercase().replace('_', " "),
        retryable: Some(retryable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chariox_app_runtime::worker_peer::BrokerCancellation;

    fn req(method: &str, params: Value) -> (impl Drop, BrokerRequest) {
        let (signal, cancellation) = BrokerCancellation::fixture();
        (
            signal,
            BrokerRequest {
                id: "req-1".into(),
                method: method.into(),
                params,
                deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(5),
                cancellation,
                callers: vec![],
                open_calls: vec![],
            },
        )
    }

    #[tokio::test]
    async fn schedules_broker_denies_all_methods_without_signed_capability() {
        let broker = AppSchedulesBroker::new(
            "alice".into(),
            "inst".into(),
            None,
            RoutingHostSlot::default(),
        );
        for (method, params) in [
            ("schedules.list_schedules", json!({})),
            ("schedules.remove_schedule", json!({ "scheduleId": "s1" })),
            (
                "schedules.upsert_schedule",
                json!({
                    "scheduleId": "s1",
                    "eventName": "tick",
                    "spec": { "kind": "interval", "interval_ms": 60_000 },
                    "enabled": true
                }),
            ),
        ] {
            let (_s, request) = req(method, params);
            assert_eq!(
                broker.dispatch(request).await.unwrap_err().code,
                "METHOD_UNAVAILABLE"
            );
        }
    }

    #[test]
    fn map_error_preserves_stable_schedule_and_installation_codes() {
        assert_eq!(
            map_error(AppScheduledEventError::InstallationNotActive).code,
            "INSTALLATION_NOT_ACTIVE"
        );
        assert_eq!(
            map_error(AppScheduledEventError::IncompatibleEventSchema(
                "tick".into()
            ))
            .code,
            "INCOMPATIBLE_EVENT_SCHEMA"
        );
        assert_eq!(
            map_error(AppScheduledEventError::Scheduled(
                ScheduledEventError::ScheduleLimitExceeded { max: 2 }
            ))
            .code,
            "SCHEDULE_LIMIT_EXCEEDED"
        );
        assert_eq!(
            map_error(AppScheduledEventError::Scheduled(
                ScheduledEventError::ScheduleNotFound
            ))
            .code,
            "SCHEDULE_NOT_FOUND"
        );
    }
}
