//! Caller-bound notification tools use the same trigger path as the shell.
use super::*;
use crate::local::{LocalDaemonResponse, WatcherRequest};
use crate::session::AgentTriggerNotificationSource;
use crate::transport::runtime_tools::{
    RuntimeToolResult, NOTIFICATION_SOURCES, NOTIFICATION_SUBSCRIBE, NOTIFICATION_UNSUBSCRIBE,
    NOTIFY_PERSON, WATCHER_ACTIVATE, WATCHER_CREATE, WATCHER_DRY_RUN, WATCHER_REMOVE,
    WATCHER_STATUS,
};

/// Canonical human-readable name for an installed App, shared by agent and person lists.
pub fn installed_app_display_name(
    installed: &chariox_app_runtime::installation::Installation,
) -> String {
    installed
        .data_release()
        .and_then(|data| data.release.display_name.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&installed.app_id)
        .to_owned()
}

/// Shapes the `chariox.notification_sources` response so `Feeds` stands first when a feed
/// exists and is omitted when there are none, matching the person's picker.
pub fn notification_sources_payload(
    feeds: Vec<serde_json::Value>,
    apps: Vec<serde_json::Value>,
    workflows: Vec<serde_json::Value>,
    machines: Vec<serde_json::Value>,
) -> serde_json::Value {
    let mut groups = Vec::with_capacity(4);
    if !feeds.is_empty() {
        groups.push("Feeds");
    }
    groups.extend(["Apps", "Workflows", "Machines"]);
    let mut map = serde_json::Map::new();
    map.insert("groups".into(), serde_json::json!(groups));
    if !feeds.is_empty() {
        map.insert("feeds".into(), serde_json::Value::Array(feeds));
    }
    map.insert("apps".into(), serde_json::Value::Array(apps));
    map.insert("workflows".into(), serde_json::Value::Array(workflows));
    map.insert("machines".into(), serde_json::Value::Array(machines));
    serde_json::Value::Object(map)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscribe {
    source: AgentTriggerNotificationSource,
    /// What the agent was asked and what it does when woken; shown as why the subscription exists.
    prompt: String,
    #[serde(default)]
    options: Vec<crate::local::NotificationOptionValue>,
    #[serde(default)]
    once: bool,
    /// Whether an occurrence waits for the running turn to end (the default) or joins it.
    mode: Option<crate::session::AgentTriggerBusyPolicy>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Unsubscribe {
    trigger_id: String,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NotifyPerson {
    title: String,
    body: Option<String>,
    link: Option<String>,
    #[serde(default)]
    priority: crate::local::PersonInboxPriority,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WatcherId {
    watcher_id: String,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Activate {
    watcher_id: String,
    paused: Option<bool>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    watcher_id: Option<String>,
}
fn invalid(error: impl std::fmt::Display) -> DaemonError {
    crate::durable_state::workflow_notifications::error(error.to_string())
}

impl KernelRuntimeState {
    pub async fn dispatch_notification_tool(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        if !self.room_agent_tools_enabled()
            || agent.archived()
            || agent.session_id() != session.id()
            || session.status() == crate::session::SessionStatus::Ended
        {
            return Err(invalid("notification tools require a live Room agent"));
        }
        self.authorize_room_provider_epoch(
            self.room_provider_origin
                .as_ref()
                .map(|(agent, _)| agent.as_str()),
            self.room_provider_origin
                .as_ref()
                .map(|(_, run)| run.as_str()),
        )?;
        if name.starts_with("chariox.watcher.") {
            let payload = self
                .dispatch_watcher_tool(session, agent, name, arguments)
                .await?;
            self.authorize_current_external_response()?;
            return Ok(RuntimeToolResult { ok: true, payload });
        }
        let response = match name {
            NOTIFY_PERSON => {
                let args: NotifyPerson = serde_json::from_value(arguments).map_err(invalid)?;
                let card_id = crate::runtime::person_inbox::notify_person(
                    self,
                    session,
                    agent.id(),
                    agent.owner_user_id(),
                    crate::runtime::person_inbox::PersonNotice {
                        title: args.title,
                        body: args.body,
                        link: args.link,
                        priority: args.priority,
                    },
                )?;
                self.authorize_current_external_response()?;
                return Ok(RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({ "card_id": card_id }),
                });
            }
            NOTIFICATION_SOURCES => {
                let _: Empty = serde_json::from_value(arguments).map_err(invalid)?;
                self.owned
                    .ensure_owner_action_notification_source(session)?;
                let guest = self.notification_guest(session.owner_user_id(), agent.owner_user_id());
                if !guest {
                    let (stored, _, _) = self
                        .owned
                        .durable_state_store
                        .notification_inventory(session.owner_user_id())?;
                    self.owned
                        .sync_app_event_notification_sources(session.owner_user_id(), &stored)?;
                    self.owned.ensure_kernel_presence_notification_source(
                        session.owner_user_id(),
                        &stored,
                    )?;
                    self.owned.ensure_person_cards_notification_source(
                        session.owner_user_id(),
                        &stored,
                    )?;
                }
                let (mut sources, _, _) = self
                    .owned
                    .durable_state_store
                    .notification_inventory(session.owner_user_id())?;
                let home_kernel = self.owned.config_projection.snapshot().daemon_id;
                let machine_names = self.notification_machine_names();
                let home_machine_name = machine_names.get(&home_kernel).cloned();
                let mut summaries = {
                    let sessions = self.owned.session_store.read();
                    // App, watcher, device and presence events belong to the owner.
                    sources.retain(|s| {
                        s.enabled
                            && super::super::workflow_notification_router::is_live_room_source(
                                &sessions, s,
                            )
                            && (s.session_id == session.id()
                                || (!guest
                                    && matches!(
                                        s.kind,
                                        crate::local::NotificationSourceKind::AppEvent
                                            | crate::local::NotificationSourceKind::Watcher
                                            | crate::local::NotificationSourceKind::Device
                                            | crate::local::NotificationSourceKind::KernelPresence
                                            | crate::local::NotificationSourceKind::PersonCards
                                    )))
                    });
                    for source in &mut sources {
                        source.available =
                            super::super::workflow_notification_router::source_available(
                                &sessions, source,
                            );
                    }
                    super::super::workflow_notification_router::summaries(&sessions, &sources)
                };
                // The owner's agent sees the owner's sources of the other kernels, as the owner's
                // list does; a collaborator's agent sees this Room's only.
                if !guest {
                    self.refresh_peer_notification_sources(session.owner_user_id())
                        .await?;
                    summaries.extend(
                        self.owned
                            .durable_state_store
                            .notification_cached_sources(session.owner_user_id())?
                            .into_iter()
                            .filter(|s| s.kernel_id != home_kernel),
                    );
                }
                self.enrich_source_summaries(session.owner_user_id(), &mut summaries);
                super::super::workflow_notification_router::sort_source_summaries(
                    &home_kernel,
                    &mut summaries,
                );

                let mut apps = Vec::new();
                let mut seen_app_events = std::collections::BTreeSet::<(String, String)>::new();
                for installation in self.room_notification_apps(session.id()) {
                    let catalog = self
                        .app_catalog(session.owner_user_id(), &installation)
                        .await
                        .map_err(|code| invalid(format!("App event unavailable: {code:?}")))?;
                    let installed = self
                        .owned
                        .durable_state_store
                        .get_app_installation(session.owner_user_id(), &installation)
                        .map_err(invalid)?;
                    let app_name = installed_app_display_name(&installed);
                    for (event, label) in catalog.outgoing_events() {
                        seen_app_events.insert((installation.clone(), event.to_owned()));
                        let event_label = label.unwrap_or(event);
                        apps.push(serde_json::json!({
                            "source": {"app": {"installation_id": installation, "event_name": event}},
                            "kind": "app",
                            "app_name": app_name,
                            "event_label": event_label,
                            "display_name": format!("{app_name} · {event_label}"),
                            "kernel_id": home_kernel,
                            "machine_name": home_machine_name,
                            "session_id": session.id(),
                            "available": true,
                        }));
                    }
                }

                let mut workflows = Vec::new();
                let mut machine_order = Vec::<String>::new();
                let mut machine_groups = std::collections::BTreeMap::<
                    String,
                    (Option<String>, bool, Vec<serde_json::Value>),
                >::new();

                for source in summaries {
                    match source.kind {
                        crate::local::NotificationSourceKind::AppEvent => {
                            if source.kernel_id == home_kernel
                                && seen_app_events.contains(&(
                                    source.session_id.clone(),
                                    source.exit_node_id.clone(),
                                ))
                            {
                                continue;
                            }
                            apps.push(serde_json::json!({
                                "source": {"workflow": {"source_id": source.source_id}},
                                "kind": source.kind,
                                "display_name": source.display_name,
                                "kernel_id": source.kernel_id,
                                "machine_name": source.machine_name,
                                "session_id": source.session_id,
                                "available": source.available,
                                "options": source.options,
                            }));
                        }
                        crate::local::NotificationSourceKind::Device
                        | crate::local::NotificationSourceKind::PersonCards
                        | crate::local::NotificationSourceKind::KernelPresence => {
                            if !machine_groups.contains_key(&source.kernel_id) {
                                machine_order.push(source.kernel_id.clone());
                            }
                            let entry = machine_groups
                                .entry(source.kernel_id.clone())
                                .or_insert_with(|| {
                                    (source.machine_name.clone(), false, Vec::new())
                                });
                            if entry.0.is_none() && source.machine_name.is_some() {
                                entry.0 = source.machine_name.clone();
                            }
                            if source.available {
                                entry.1 = true;
                            }
                            entry.2.push(serde_json::json!({
                                "source": {"workflow": {"source_id": source.source_id}},
                                "kind": source.kind,
                                "display_name": source.display_name,
                                "available": source.available,
                                "options": source.options,
                            }));
                        }
                        crate::local::NotificationSourceKind::WorkflowExit
                        | crate::local::NotificationSourceKind::WorkflowRun
                        | crate::local::NotificationSourceKind::Watcher
                        | crate::local::NotificationSourceKind::OwnerAction => {
                            workflows.push(serde_json::json!({
                                "source": {"workflow": {"source_id": source.source_id}},
                                "kind": source.kind,
                                "display_name": source.display_name,
                                "room_title": source.room_title,
                                "kernel_id": source.kernel_id,
                                "machine_name": source.machine_name,
                                "session_id": source.session_id,
                                "available": source.available,
                                "options": source.options,
                            }));
                        }
                    }
                }
                apps.sort_by(|a, b| {
                    let a_avail = a["available"].as_bool().unwrap_or(false);
                    let b_avail = b["available"].as_bool().unwrap_or(false);
                    (!a_avail).cmp(&(!b_avail)).then_with(|| {
                        a["display_name"]
                            .as_str()
                            .unwrap_or("")
                            .to_lowercase()
                            .cmp(&b["display_name"].as_str().unwrap_or("").to_lowercase())
                    })
                });
                let machines = machine_order
                    .into_iter()
                    .filter_map(|kernel_id| {
                        let (machine_name, available, sources) = machine_groups.remove(&kernel_id)?;
                        Some(serde_json::json!({
                            "kernel_id": kernel_id,
                            "machine_name": machine_name.unwrap_or_else(|| "Unnamed machine".to_owned()),
                            "available": available,
                            "sources": sources,
                        }))
                    })
                    .collect::<Vec<_>>();

                self.authorize_current_external_response()?;
                return Ok(RuntimeToolResult {
                    ok: true,
                    payload: notification_sources_payload(Vec::new(), apps, workflows, machines),
                });
            }
            NOTIFICATION_SUBSCRIBE => {
                let args: Subscribe = serde_json::from_value(arguments).map_err(invalid)?;
                if args.prompt.trim().is_empty() {
                    return Err(invalid(
                        "write in prompt what you were asked and what to do when the notification arrives",
                    ));
                }
                self.create_agent_trigger(
                    crate::local::CreateAgentTriggerRequest {
                        session_id: session.id().into(),
                        agent_id: agent.id().into(),
                        source: crate::local::AgentTriggerSourceRequest::Notification {
                            source: args.source,
                            options: args.options,
                            once: args.once,
                        },
                        busy_policy: args.mode,
                        prompt: Some(args.prompt),
                    },
                    agent.owner_user_id(),
                )
                .await?
            }
            NOTIFICATION_UNSUBSCRIBE => {
                let args: Unsubscribe = serde_json::from_value(arguments).map_err(invalid)?;
                if !session.agent_triggers().iter().any(|trigger| {
                    trigger.id() == args.trigger_id
                        && trigger.agent_id() == agent.id()
                        && matches!(
                            trigger.source(),
                            crate::session::AgentTriggerSource::Notification { .. }
                        )
                }) {
                    return Err(invalid(
                        "notification trigger does not belong to the calling agent",
                    ));
                }
                self.delete_agent_trigger(
                    crate::local::DeleteAgentTriggerRequest {
                        session_id: session.id().into(),
                        trigger_id: args.trigger_id,
                    },
                    agent.owner_user_id(),
                )
                .await?
            }
            _ => return Err(invalid("unknown notification tool")),
        };
        self.authorize_current_external_response()?;
        let trigger = match response {
            crate::local::LocalDaemonResponse::AgentTriggerCreated { trigger, .. }
            | crate::local::LocalDaemonResponse::AgentTriggerDeleted { trigger, .. } => trigger,
            _ => return Err(invalid("unexpected notification subscription result")),
        };
        Ok(RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({"trigger_id":trigger.id(),"source":trigger.source(),"enabled":trigger.enabled()}),
        })
    }

    /// The watcher tools act for the Room's owner; the calling agent is responsible for what it makes.
    async fn dispatch_watcher_tool(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        if self.notification_guest(session.owner_user_id(), agent.owner_user_id()) {
            return Err(invalid(
                "watchers are the Room owner's sources; a collaborator's agent cannot use them",
            ));
        }
        let caller = agent.owner_user_id();
        let request = match name {
            WATCHER_CREATE => {
                let (watcher_id, manifest, script) =
                    super::super::watchers::manifest_and_script(arguments)?;
                match watcher_id {
                    Some(watcher_id) => WatcherRequest::Update {
                        watcher_id,
                        manifest,
                        script,
                    },
                    None => WatcherRequest::Create {
                        session_id: session.id().into(),
                        manifest,
                        script,
                    },
                }
            }
            WATCHER_DRY_RUN => {
                let args: WatcherId = serde_json::from_value(arguments).map_err(invalid)?;
                WatcherRequest::DryRun {
                    watcher_id: args.watcher_id,
                }
            }
            WATCHER_ACTIVATE => {
                let args: Activate = serde_json::from_value(arguments).map_err(invalid)?;
                match args.paused {
                    None => WatcherRequest::Activate {
                        watcher_id: args.watcher_id,
                    },
                    Some(paused) => WatcherRequest::Pause {
                        watcher_id: args.watcher_id,
                        paused,
                    },
                }
            }
            WATCHER_STATUS => {
                let args: Status = serde_json::from_value(arguments).map_err(invalid)?;
                let Some(watcher_id) = args.watcher_id else {
                    let watchers = self
                        .owned
                        .durable_state_store
                        .watchers(Some(session.owner_user_id()))?;
                    return Ok(serde_json::json!({
                        "watchers": watchers.iter().map(|record| record.summary()).collect::<Vec<_>>(),
                    }));
                };
                let record = self.caller_watcher(&watcher_id, caller)?;
                return Ok(super::super::watchers::watcher_status(&record));
            }
            WATCHER_REMOVE => {
                let args: WatcherId = serde_json::from_value(arguments).map_err(invalid)?;
                WatcherRequest::Remove {
                    watcher_id: args.watcher_id,
                }
            }
            _ => return Err(invalid("unknown watcher tool")),
        };
        Ok(
            match self
                .watcher_request(request, caller, Some(agent.id()))
                .await?
            {
                LocalDaemonResponse::Watcher { watcher } => {
                    serde_json::json!({ "watcher": watcher })
                }
                LocalDaemonResponse::WatcherDryRun { result } => {
                    serde_json::to_value(result).map_err(|e| invalid(e.to_string()))?
                }
                LocalDaemonResponse::WatcherRemoved { watcher_id } => {
                    serde_json::json!({ "removed": watcher_id })
                }
                _ => return Err(invalid("unexpected watcher result")),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Subscribe;
    use crate::session::AgentTriggerBusyPolicy;

    fn parse(mode: Option<&str>) -> Result<Subscribe, serde_json::Error> {
        let mut args = serde_json::json!({
            "source": {"workflow": {"source_id": "wf-exit"}},
            "prompt": "Review what arrives",
        });
        if let Some(mode) = mode {
            args["mode"] = mode.into();
        }
        serde_json::from_value(args)
    }

    #[test]
    fn the_subscribe_tool_takes_queue_or_steer_and_nothing_else() {
        assert_eq!(
            parse(None).unwrap().mode,
            None,
            "the kernel's default is queue"
        );
        assert_eq!(
            parse(Some("steer")).unwrap().mode,
            Some(AgentTriggerBusyPolicy::Steer)
        );
        assert_eq!(
            parse(Some("queue")).unwrap().mode,
            Some(AgentTriggerBusyPolicy::Queue)
        );
        assert!(parse(Some("interrupt")).is_err());
    }
}
