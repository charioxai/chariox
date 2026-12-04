//! Protocol 1024 SDK calls (`schedules.*`): an App whose signed manifest
//! declares `capabilities.schedules` registers durable cadence schedules
//! against its own declared incoming events within its signed schedule cap.
//!
//! - `schedules.upsert_schedule {scheduleId, eventName, spec, enabled?, attestationRef?}`
use super::app_event_routing_broker::RoutingHostSlot;
use super::app_operation_budget::AppOperationBudget;
use super::app_scheduled_events_runtime::AppScheduledEventError;
use chariox_app_package::ScheduleAccess;
use chariox_app_runtime::scheduled_events::{
    ScheduleSpec, ScheduledEventError, UpsertScheduleRequest,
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

fn default_enabled() -> bool {
    true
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
                Ok(json!({
                    "scheduleId": record.schedule_id,
                    "eventName": record.event_name,
                    "enabled": record.enabled,
                    "nextFireAtMs": record.next_fire_at_ms,
                }))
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
