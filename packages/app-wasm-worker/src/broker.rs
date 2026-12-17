//! WIT-to-wire conversions. No ambient IO is linked by this module.
use crate::{
    bindings::chariox::{
        app1_0_0::{app_types as types, connections, events, host, schedule, state, validation},
        app1_1_0::{event_routing, folders, schedules, workspace},
    },
    host::{app_error, json, Host},
    ipc::error,
    scope::Scope,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde_json::{json, Value};
use wasmtime::component::{Accessor, HasSelf};

pub fn context<T: Send>(
    accessor: &Accessor<T, HasSelf<Host>>,
) -> Result<(crate::ipc::Ipc, Scope), types::AppError> {
    accessor.with(|mut access| {
        let host = access.get();
        Ok((host.ipc.clone(), host.scope()?))
    })
}
fn invalid() -> types::AppError {
    app_error(error("APP_BROKER_PROTOCOL", "invalid broker response"))
}
pub fn text(value: &Value, key: &str) -> Result<String, types::AppError> {
    value[key].as_str().map(String::from).ok_or_else(invalid)
}
pub fn number(value: &Value, key: &str) -> Result<u64, types::AppError> {
    value[key].as_u64().ok_or_else(invalid)
}
fn receipt(value: &Value) -> Result<types::Receipt, types::AppError> {
    Ok(types::Receipt {
        receipt_id: text(value, "receiptId")?,
        state: text(value, "state")?,
    })
}
pub fn wake(value: &types::Wake) -> Value {
    json!({"id": value.id, "dueAtMs": value.due_at_ms, "revision": value.revision})
}
fn wakes(value: Value) -> Result<Vec<types::Wake>, types::AppError> {
    value["wakes"]
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|value| {
            Ok(types::Wake {
                id: text(value, "id")?,
                due_at_ms: number(value, "dueAtMs")?,
                revision: value["revision"].as_str().map(String::from),
            })
        })
        .collect()
}
fn occurrence(value: types::Occurrence) -> Result<Value, types::AppError> {
    let artifacts: Vec<Value> = value.invocation.artifacts.into_iter().map(|artifact| json!({"name": artifact.name, "mediaType": artifact.media_type, "reference": artifact.reference, "sizeBytes": artifact.size_bytes, "digest": artifact.digest})).collect();
    let mut result = json!({"automationId": value.automation_id, "occurrenceId": value.occurrence_id, "eventVersion": value.event_version, "occurredAtMs": value.occurred_at_ms, "payload": json(&value.payload)?, "invocation": {"prompt": value.invocation.prompt, "artifacts": artifacts}});
    if let Some(revision) = value.schedule_revision {
        result["scheduleRevision"] = revision.into();
    }
    Ok(result)
}
async fn call<T: Send>(
    accessor: &Accessor<T, HasSelf<Host>>,
    method: &str,
    params: Value,
) -> Result<Value, types::AppError> {
    let (ipc, scope) = context(accessor)?;
    ipc.call(&scope, method, params).await.map_err(app_error)
}
impl state::Host for Host {}
impl<T: Send> state::HostWithStore<T> for HasSelf<Host> {
    async fn get(
        accessor: &Accessor<T, Self>,
        key: String,
    ) -> Result<Option<state::StateRecord>, types::AppError> {
        let result = call(accessor, "state.get", json!({"key":key})).await?;
        if result.is_null() {
            return Ok(None);
        }
        Ok(Some(state::StateRecord {
            value: result.get("value").ok_or_else(invalid)?.to_string(),
            version: number(&result, "version")?,
        }))
    }
    async fn transact(
        accessor: &Accessor<T, Self>,
        tx: state::Transaction,
    ) -> Result<state::Committed, types::AppError> {
        Self::transact_bounded(
            accessor,
            tx,
            state::CommitWindow {
                not_before_ms: None,
                before_ms: None,
            },
        )
        .await
    }
    async fn transact_bounded(
        accessor: &Accessor<T, Self>,
        tx: state::Transaction,
        window: state::CommitWindow,
    ) -> Result<state::Committed, types::AppError> {
        let checks: Vec<_> = tx
            .checks
            .into_iter()
            .map(|check| json!({"key":check.key,"version":check.version}))
            .collect();
        let writes = tx
            .writes
            .into_iter()
            .map(|write| match write {
                state::Write::Put((key, value)) => Ok(json!({"key":key,"value":json(&value)?})),
                state::Write::Delete(key) => Ok(json!({"key":key,"delete":true})),
            })
            .collect::<Result<Vec<_>, types::AppError>>()?;
        let occurrences = tx
            .occurrences
            .into_iter()
            .map(occurrence)
            .collect::<Result<Vec<_>, _>>()?;
        let wakes: Vec<_> = tx
            .wakes
            .into_iter()
            .map(|change| match change {
                state::WakeChange::Set(value) => {
                    let mut result = wake(&value);
                    result["op"] = "set".into();
                    result
                }
                state::WakeChange::Cancel(id) => json!({"op":"cancel","id":id}),
            })
            .collect();
        let mut params = json!({"schemaVersion":tx.schema_version,"checks":checks,"writes":writes,"occurrences":occurrences,"wakes":wakes});
        if let Some(lo) = window.not_before_ms {
            params["commitNotBeforeMs"] = json!(lo);
        }
        if let Some(hi) = window.before_ms {
            params["commitBeforeMs"] = json!(hi);
        }
        let value = call(accessor, "state.transaction", params).await?;
        let receipts = value["receipts"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .map(receipt)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(state::Committed {
            revision: number(&value, "revision")?,
            receipts,
        })
    }
}
impl schedule::Host for Host {}
impl<T: Send> schedule::HostWithStore<T> for HasSelf<Host> {
    async fn set(
        accessor: &Accessor<T, Self>,
        value: types::Wake,
    ) -> Result<Vec<types::Wake>, types::AppError> {
        wakes(call(accessor, "schedule.set", wake(&value)).await?)
    }
    async fn cancel(
        accessor: &Accessor<T, Self>,
        id: String,
    ) -> Result<Vec<types::Wake>, types::AppError> {
        wakes(call(accessor, "schedule.cancel", json!({"id":id})).await?)
    }
    async fn list(accessor: &Accessor<T, Self>) -> Result<Vec<types::Wake>, types::AppError> {
        wakes(call(accessor, "schedule.list", json!({})).await?)
    }
}
impl events::Host for Host {
    fn occurrence_id(
        &mut self,
        source_key: String,
        occurred_at_ms: u64,
    ) -> Result<String, types::AppError> {
        use sha2::{Digest, Sha256};
        if source_key.is_empty()
            || source_key.len() > 4096
            || occurred_at_ms > 9_007_199_254_740_991
        {
            return Err(app_error(error(
                "INVALID_ARGUMENT",
                "invalid occurrence identity",
            )));
        }
        let digest = Sha256::digest(
            json!(["chariox.app-occurrence-id.v1", source_key, occurred_at_ms])
                .to_string()
                .as_bytes(),
        );
        Ok(format!("evt1.{occurred_at_ms}.{digest:x}"))
    }
}
impl<T: Send> events::HostWithStore<T> for HasSelf<Host> {
    async fn emit(
        accessor: &Accessor<T, Self>,
        value: types::Occurrence,
    ) -> Result<types::Receipt, types::AppError> {
        receipt(&call(accessor, "events.emit", occurrence(value)?).await?)
    }
    async fn status(
        accessor: &Accessor<T, Self>,
        receipt_id: String,
    ) -> Result<types::Receipt, types::AppError> {
        receipt(&call(accessor, "events.status", json!({"receiptId":receipt_id})).await?)
    }
    async fn retry(
        accessor: &Accessor<T, Self>,
        receipt_id: String,
    ) -> Result<types::Receipt, types::AppError> {
        receipt(&call(accessor, "events.retry", json!({"receiptId":receipt_id})).await?)
    }
    async fn automations(
        accessor: &Accessor<T, Self>,
    ) -> Result<Vec<events::Automation>, types::AppError> {
        call(accessor, "events.automations", json!({})).await?["automations"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .map(|value| {
                Ok(events::Automation {
                    automation_id: text(value, "automationId")?,
                    event: text(value, "event")?,
                    event_version: number(value, "eventVersion")?
                        .try_into()
                        .map_err(|_| invalid())?,
                    state: text(value, "state")?,
                    last_receipt: if value["lastReceipt"].is_null() {
                        None
                    } else {
                        Some(receipt(&value["lastReceipt"])?)
                    },
                })
            })
            .collect()
    }
    async fn subscribe(
        accessor: &Accessor<T, Self>,
        name: String,
    ) -> Result<wasmtime::component::StreamReader<types::LiveEvent>, types::AppError> {
        crate::streams::subscribe(accessor, name)
    }
}
impl connections::Host for Host {}
impl<T: Send> connections::HostWithStore<T> for HasSelf<Host> {
    async fn list(
        accessor: &Accessor<T, Self>,
    ) -> Result<Vec<connections::Connection>, types::AppError> {
        call(accessor, "connections.list", json!({})).await?["connections"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .map(|value| {
                Ok(connections::Connection {
                    generator_id: text(value, "generatorId")?,
                    connection_id: text(value, "connectionId")?,
                    actions: serde_json::from_value(value["actions"].clone())
                        .map_err(|_| invalid())?,
                })
            })
            .collect()
    }
    async fn action(
        accessor: &Accessor<T, Self>,
        request: connections::ActionRequest,
    ) -> Result<connections::ActionResult, types::AppError> {
        let mut params = json!({"connectionId": request.connection_id,"action":request.action});
        if let Some(value) = request.input {
            params["input"] = json(&value)?;
        }
        if let Some(value) = request.context {
            params["context"] = json(&value)?;
        }
        if let Some(value) = request.idempotency_key {
            params["idempotencyKey"] = value.into();
        }
        let value = call(accessor, "connections.action", params).await?;
        Ok(connections::ActionResult {
            accepted: value["accepted"].as_bool().ok_or_else(invalid)?,
            result: value.get("result").ok_or_else(invalid)?.to_string(),
            idempotency_key: text(&value, "idempotencyKey")?,
        })
    }
}
impl host::Host for Host {}
impl<T: Send> host::HostWithStore<T> for HasSelf<Host> {
    async fn notify(
        accessor: &Accessor<T, Self>,
        title: String,
        body: Option<String>,
    ) -> Result<String, types::AppError> {
        let value = call(accessor, "host.notify", json!({"title":title,"body":body})).await?;
        text(&value, "notificationId")
    }
    async fn open_link(
        accessor: &Accessor<T, Self>,
        url: String,
    ) -> Result<host::Offer, types::AppError> {
        let value = call(accessor, "host.open_link", json!({"url":url})).await?;
        Ok(host::Offer {
            offer_id: text(&value, "operationId")?,
            state: text(&value, "state")?,
        })
    }
    async fn write_clipboard(
        accessor: &Accessor<T, Self>,
        text_value: String,
    ) -> Result<host::Offer, types::AppError> {
        let value = call(accessor, "host.clipboard_write", json!({"text":text_value})).await?;
        Ok(host::Offer {
            offer_id: text(&value, "operationId")?,
            state: text(&value, "state")?,
        })
    }
    async fn pick_file(
        accessor: &Accessor<T, Self>,
        request: host::Pick,
    ) -> Result<Vec<String>, types::AppError> {
        let mut state = picked(
            &call(
                accessor,
                "host.pick_file",
                json!({"multiple":request.multiple,"accept":request.accept}),
            )
            .await?,
        )?;
        let mut open = OpenPick::new(accessor, &state)?;
        loop {
            match state {
                host::Picked::Granted(grants) => {
                    open.answered();
                    return Ok(grants);
                }
                host::Picked::Pending(operation_id) => {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    state = picked(&status(accessor, &operation_id).await?)?;
                }
                host::Picked::Declined => {
                    open.answered();
                    return Err(app_error(error("CANCELLED", "file selection cancelled")));
                }
                host::Picked::Expired => {
                    open.answered();
                    return Err(app_error(error(
                        "FILE_PICK_EXPIRED",
                        "file selection expired; pick again",
                    )));
                }
            }
        }
    }
    async fn request_file(
        accessor: &Accessor<T, Self>,
        request: host::Pick,
    ) -> Result<host::Picked, types::AppError> {
        picked(
            &call(
                accessor,
                "host.pick_file",
                json!({"multiple":request.multiple,"accept":request.accept}),
            )
            .await?,
        )
    }
    async fn await_file(
        accessor: &Accessor<T, Self>,
        operation_id: String,
        wait_ms: u32,
    ) -> Result<host::Picked, types::AppError> {
        let until = tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms.into());
        let mut open = OpenPick::new(accessor, &host::Picked::Pending(operation_id.clone()))?;
        loop {
            let state = picked(&status(accessor, &operation_id).await?)?;
            if !matches!(state, host::Picked::Pending(_)) || tokio::time::Instant::now() >= until {
                // The caller has the request's id back, or the answer: either way it is no longer waiting on it here.
                open.answered();
                return Ok(state);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
}
/// A request for files a call is waiting on. When the call goes away while it waits (its window
/// closed, its deadline passed), nobody holds the request's id to ask again, so the request ends
/// and the kernel closes the person's prompt instead of keeping it for ten minutes.
struct OpenPick {
    ipc: crate::ipc::Ipc,
    operation_id: String,
    waiting: bool,
}
impl OpenPick {
    fn new<T: Send>(
        accessor: &Accessor<T, HasSelf<Host>>,
        state: &host::Picked,
    ) -> Result<Self, types::AppError> {
        let operation_id = match state {
            host::Picked::Pending(id) => id.clone(),
            _ => String::new(),
        };
        Ok(Self {
            ipc: context(accessor)?.0,
            waiting: !operation_id.is_empty(),
            operation_id,
        })
    }
    fn answered(&mut self) {
        self.waiting = false;
    }
}
impl Drop for OpenPick {
    fn drop(&mut self) {
        if self.waiting {
            self.ipc.cleanup(
                "host.pick_file_cancel",
                json!({"operationId": self.operation_id}),
            );
        }
    }
}
async fn status<T: Send>(
    accessor: &Accessor<T, HasSelf<Host>>,
    operation_id: &str,
) -> Result<Value, types::AppError> {
    call(
        accessor,
        "host.pick_file_status",
        json!({"operationId":operation_id}),
    )
    .await
}
/// What the kernel's file broker says about a request for files, as the App reads it.
fn picked(value: &Value) -> Result<host::Picked, types::AppError> {
    match value["state"].as_str() {
        Some("granted") => serde_json::from_value(value["grantIds"].clone())
            .map(host::Picked::Granted)
            .map_err(|_| invalid()),
        Some("pending") => Ok(host::Picked::Pending(text(value, "operationId")?)),
        Some("declined") => Ok(host::Picked::Declined),
        Some("expired") => Ok(host::Picked::Expired),
        _ => Err(invalid()),
    }
}
fn operation(value: Value) -> Result<validation::Operation, types::AppError> {
    let state = match value["state"].as_str() {
        Some("pending") => validation::OpState::Pending,
        Some("approved") => validation::OpState::Approved,
        Some("denied") => validation::OpState::Denied,
        Some("expired") => validation::OpState::Expired,
        Some("cancelled") => validation::OpState::Cancelled,
        Some("reconciliation") => validation::OpState::Reconciliation,
        _ => return Err(invalid()),
    };
    Ok(validation::Operation {
        operation_id: text(&value, "operationId")?,
        state,
    })
}
impl validation::Host for Host {}
impl<T: Send> validation::HostWithStore<T> for HasSelf<Host> {
    async fn request(
        accessor: &Accessor<T, Self>,
        request: validation::ApprovalRequest,
    ) -> Result<validation::Operation, types::AppError> {
        let mut params = json!({"action":request.action,"parameters":json(&request.parameters)?});
        if let Some(value) = request.operation_id {
            params["operationId"] = value.into();
        }
        if let Some(value) = request.connection_id {
            params["connectionId"] = value.into();
        }
        operation(call(accessor, "validation.request", params).await?)
    }
    async fn status(
        accessor: &Accessor<T, Self>,
        operation_id: String,
    ) -> Result<validation::Operation, types::AppError> {
        operation(
            call(
                accessor,
                "validation.status",
                json!({"operationId":operation_id}),
            )
            .await?,
        )
    }
}

fn route(value: &Value) -> Result<event_routing::Route, types::AppError> {
    Ok(event_routing::Route {
        route_id: text(value, "routeId")?,
        event: text(value, "event")?,
        repository: text(value, "repository")?,
        source_event_type: text(value, "sourceEventType")?,
        source_event_version: u32::try_from(number(value, "sourceEventVersion")?)
            .map_err(|_| invalid())?,
        active: value["active"].as_bool().ok_or_else(invalid)?,
        pending: number(value, "pending")?,
        delivered: number(value, "delivered")?,
        failed: number(value, "failed")?,
        expired: number(value, "expired")?,
    })
}
fn target(value: &Value) -> Result<event_routing::Target, types::AppError> {
    Ok(event_routing::Target {
        automation_id: text(value, "automationId")?,
        event: text(value, "event")?,
        kind: text(value, "kind")?,
        agent_id: value["agentId"].as_str().map(String::from),
        state: text(value, "state")?,
    })
}
fn list<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, types::AppError> {
    value[key].as_array().ok_or_else(invalid)
}
impl event_routing::Host for Host {}
impl<T: Send> event_routing::HostWithStore<T> for HasSelf<Host> {
    async fn ensure_route(
        accessor: &Accessor<T, Self>,
        spec: event_routing::RouteSpec,
    ) -> Result<event_routing::Route, types::AppError> {
        let params = json!({
            "routeId": spec.route_id, "event": spec.event, "repository": spec.repository,
            "sourceEventType": spec.source_event_type, "sourceEventVersion": spec.source_event_version,
        });
        route(&call(accessor, "routing.ensure_route", params).await?)
    }
    async fn remove_route(
        accessor: &Accessor<T, Self>,
        route_id: String,
    ) -> Result<(), types::AppError> {
        call(
            accessor,
            "routing.remove_route",
            json!({"routeId":route_id}),
        )
        .await?;
        Ok(())
    }
    async fn set_route_active(
        accessor: &Accessor<T, Self>,
        route_id: String,
        active: bool,
    ) -> Result<event_routing::Route, types::AppError> {
        let params = json!({"routeId":route_id,"active":active});
        route(&call(accessor, "routing.set_route_active", params).await?)
    }
    async fn list_routes(
        accessor: &Accessor<T, Self>,
    ) -> Result<Vec<event_routing::Route>, types::AppError> {
        let value = call(accessor, "routing.list_routes", json!({})).await?;
        list(&value, "routes")?.iter().map(route).collect()
    }
    async fn connection_status(
        accessor: &Accessor<T, Self>,
    ) -> Result<event_routing::ConnectionState, types::AppError> {
        let value = call(accessor, "routing.connection_status", json!({})).await?;
        Ok(event_routing::ConnectionState {
            generator_id: text(&value, "generatorId")?,
            connection_id: value["connectionId"].as_str().map(String::from),
            status: text(&value, "status")?,
            max_routes: u32::try_from(number(&value, "maxRoutes")?).map_err(|_| invalid())?,
            routes: u32::try_from(number(&value, "routes")?).map_err(|_| invalid())?,
        })
    }
    async fn connection_resources(
        accessor: &Accessor<T, Self>,
        query: Option<String>,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<String, types::AppError> {
        let params = json!({"query":query,"cursor":cursor,"limit":limit});
        let value = call(accessor, "routing.connection_resources", params).await?;
        Ok(value.get("page").ok_or_else(invalid)?.to_string())
    }
    async fn start_authorization(
        accessor: &Accessor<T, Self>,
        return_url: Option<String>,
    ) -> Result<event_routing::Authorization, types::AppError> {
        let value = call(
            accessor,
            "routing.start_authorization",
            json!({"returnUrl":return_url}),
        )
        .await?;
        Ok(event_routing::Authorization {
            authorization_id: text(&value, "authorizationId")?,
            url: text(&value, "url")?,
        })
    }
    async fn bind_agent(
        accessor: &Accessor<T, Self>,
        event: String,
        agent_id: Option<String>,
    ) -> Result<event_routing::Target, types::AppError> {
        let params = json!({"event":event,"agentId":agent_id});
        target(&call(accessor, "routing.bind_agent", params).await?)
    }
    async fn bind_workflow(
        accessor: &Accessor<T, Self>,
        event: String,
        session_id: String,
        publication_ref: String,
        queue_ref: Option<String>,
    ) -> Result<event_routing::Target, types::AppError> {
        let params = json!({"event":event,"sessionId":session_id,"publicationRef":publication_ref,"queueRef":queue_ref});
        target(&call(accessor, "routing.bind_workflow", params).await?)
    }
    async fn unbind_target(
        accessor: &Accessor<T, Self>,
        automation_id: String,
    ) -> Result<(), types::AppError> {
        call(
            accessor,
            "routing.unbind_target",
            json!({"automationId":automation_id}),
        )
        .await?;
        Ok(())
    }
    async fn list_targets(
        accessor: &Accessor<T, Self>,
    ) -> Result<Vec<event_routing::Target>, types::AppError> {
        let value = call(accessor, "routing.list_targets", json!({})).await?;
        list(&value, "targets")?.iter().map(target).collect()
    }
    async fn upsert_filter_rule(
        accessor: &Accessor<T, Self>,
        spec: event_routing::FilterRuleSpec,
    ) -> Result<event_routing::FilterRule, types::AppError> {
        let params = json!({
            "ruleId": spec.rule_id,
            "repository": spec.repository,
            "sourceEvent": spec.source_event,
            "sourceEventVersion": spec.source_event_version,
            "targetEvent": spec.target_event,
            "filter": json(&spec.filter)?,
            "enabled": spec.enabled,
            "attestationRef": spec.attestation_ref,
        });
        let value = call(accessor, "routing.upsert_filter_rule", params).await?;
        Ok(event_routing::FilterRule {
            rule_id: text(&value, "ruleId")?,
            route_id: text(&value, "routeId")?,
            source_event: text(&value, "sourceEvent")?,
            target_event: text(&value, "targetEvent")?,
            enabled: value["enabled"].as_bool().ok_or_else(invalid)?,
        })
    }
}

impl schedules::Host for Host {}
impl<T: Send> schedules::HostWithStore<T> for HasSelf<Host> {
    async fn upsert_schedule(
        accessor: &Accessor<T, Self>,
        spec: schedules::ScheduleSpec,
    ) -> Result<schedules::Schedule, types::AppError> {
        let params = json!({
            "scheduleId": spec.schedule_id,
            "eventName": spec.event_name,
            "spec": json(&spec.spec)?,
            "enabled": spec.enabled,
            "attestationRef": spec.attestation_ref,
        });
        let value = call(accessor, "schedules.upsert_schedule", params).await?;
        schedule_record(&value)
    }

    async fn remove_schedule(
        accessor: &Accessor<T, Self>,
        schedule_id: String,
    ) -> Result<(), types::AppError> {
        call(
            accessor,
            "schedules.remove_schedule",
            json!({ "scheduleId": schedule_id }),
        )
        .await?;
        Ok(())
    }

    async fn list_schedules(
        accessor: &Accessor<T, Self>,
    ) -> Result<Vec<schedules::Schedule>, types::AppError> {
        let value = call(accessor, "schedules.list_schedules", json!({})).await?;
        list(&value, "schedules")?
            .iter()
            .map(schedule_record)
            .collect()
    }
}

fn schedule_record(value: &Value) -> Result<schedules::Schedule, types::AppError> {
    Ok(schedules::Schedule {
        schedule_id: text(value, "scheduleId")?,
        event_name: text(value, "eventName")?,
        enabled: value["enabled"].as_bool().ok_or_else(invalid)?,
        next_fire_at_ms: value["nextFireAtMs"].as_i64().ok_or_else(invalid)?,
    })
}

impl workspace::Host for Host {}
impl<T: Send> workspace::HostWithStore<T> for HasSelf<Host> {
    async fn changes(
        accessor: &Accessor<T, Self>,
        worktree: String,
    ) -> Result<String, types::AppError> {
        json_text(call(accessor, "workspace.changes", json!({"worktree":worktree})).await?)
    }
    async fn commit(
        accessor: &Accessor<T, Self>,
        worktree: String,
        files: Vec<String>,
        message: String,
        branch: Option<String>,
        account: String,
    ) -> Result<String, types::AppError> {
        let params = json!({"worktree":worktree,"files":files,"message":message,"branch":branch,"account":account});
        json_text(call(accessor, "workspace.commit", params).await?)
    }
    async fn push(
        accessor: &Accessor<T, Self>,
        worktree: String,
        account: String,
    ) -> Result<String, types::AppError> {
        let params = json!({"worktree":worktree,"account":account});
        json_text(call(accessor, "workspace.push", params).await?)
    }
}

fn json_text(value: Value) -> Result<String, types::AppError> {
    Ok(value.to_string())
}

const MAX_FOLDER_WRITE_BYTES: usize = 512 * 1024;

struct OpenFolderPick {
    ipc: crate::ipc::Ipc,
    operation_id: String,
    waiting: bool,
}
impl OpenFolderPick {
    fn new<T: Send>(
        accessor: &Accessor<T, HasSelf<Host>>,
        operation_id: String,
    ) -> Result<Self, types::AppError> {
        Ok(Self {
            ipc: context(accessor)?.0,
            waiting: !operation_id.is_empty(),
            operation_id,
        })
    }
    fn answered(&mut self) {
        self.waiting = false;
    }
}
impl Drop for OpenFolderPick {
    fn drop(&mut self) {
        if self.waiting {
            self.ipc.cleanup(
                "host.pick_folder_cancel",
                json!({"operationId": self.operation_id}),
            );
        }
    }
}

fn picked_folder(value: &Value) -> Result<folders::PickedFolder, types::AppError> {
    match value["state"].as_str() {
        Some("granted") => Ok(folders::PickedFolder::Granted(text(value, "grantId")?)),
        Some("pending") => Ok(folders::PickedFolder::Pending(text(value, "operationId")?)),
        Some("declined") | Some("cancelled") => Ok(folders::PickedFolder::Declined),
        Some("expired") => Ok(folders::PickedFolder::Expired),
        _ => Err(invalid()),
    }
}

impl folders::Host for Host {}
impl<T: Send> folders::HostWithStore<T> for HasSelf<Host> {
    async fn request_folder(
        accessor: &Accessor<T, Self>,
        reason: String,
        mode: Option<String>,
    ) -> Result<folders::PickedFolder, types::AppError> {
        let mut params = json!({"reason": reason});
        if let Some(mode) = mode {
            params["mode"] = mode.into();
        }
        picked_folder(&call(accessor, "host.pick_folder", params).await?)
    }

    async fn await_folder(
        accessor: &Accessor<T, Self>,
        operation_id: String,
        wait_ms: u32,
    ) -> Result<folders::PickedFolder, types::AppError> {
        let until = tokio::time::Instant::now() + std::time::Duration::from_millis(wait_ms.into());
        let mut open = OpenFolderPick::new(accessor, operation_id.clone())?;
        loop {
            let value = call(
                accessor,
                "host.pick_folder_status",
                json!({"operationId": operation_id}),
            )
            .await?;
            let state = picked_folder(&value)?;
            if !matches!(state, folders::PickedFolder::Pending(_))
                || tokio::time::Instant::now() >= until
            {
                open.answered();
                return Ok(state);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    async fn list(
        accessor: &Accessor<T, Self>,
        grant_id: String,
        rel_path: String,
    ) -> Result<Vec<folders::Entry>, types::AppError> {
        let value = call(
            accessor,
            "folders.list",
            json!({"grantId": grant_id, "path": rel_path}),
        )
        .await?;
        list(&value, "entries")?
            .iter()
            .map(|entry| {
                Ok(folders::Entry {
                    name: text(entry, "name")?,
                    kind: text(entry, "kind")?,
                    size: number(entry, "size")?,
                })
            })
            .collect()
    }

    async fn read(
        accessor: &Accessor<T, Self>,
        grant_id: String,
        rel_path: String,
    ) -> Result<Vec<u8>, types::AppError> {
        let value = call(
            accessor,
            "folders.read",
            json!({"grantId": grant_id, "path": rel_path}),
        )
        .await?;
        let encoded = text(&value, "bytesBase64")?;
        B64.decode(encoded.as_bytes()).map_err(|_| invalid())
    }

    async fn write(
        accessor: &Accessor<T, Self>,
        grant_id: String,
        rel_path: String,
        contents: Vec<u8>,
    ) -> Result<u64, types::AppError> {
        if contents.len() > MAX_FOLDER_WRITE_BYTES {
            return Err(app_error(error(
                "QUOTA_EXCEEDED",
                "File exceeds broker write limit",
            )));
        }
        let value = call(
            accessor,
            "folders.write",
            json!({
                "grantId": grant_id,
                "path": rel_path,
                "bytesBase64": B64.encode(&contents),
            }),
        )
        .await?;
        number(&value, "bytes")
    }

    async fn remove(
        accessor: &Accessor<T, Self>,
        grant_id: String,
        rel_path: String,
    ) -> Result<(), types::AppError> {
        call(
            accessor,
            "folders.remove",
            json!({"grantId": grant_id, "path": rel_path}),
        )
        .await?;
        Ok(())
    }
}
