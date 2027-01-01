//! Every active route of an installed App is a source on the ordinary notification router: one
//! occurrence per event the route accepts. An outside agent follows an App's events directly.
use super::*;
use crate::durable_state::workflow_notifications::naming;
use crate::local::{NotificationSourceKind, NotificationSourceOption, WorkflowNotificationSource};
use chariox_app_runtime::app_inbox::InboxRoute;

fn source_of(
    kernel: &str,
    route: &InboxRoute,
    options: Vec<NotificationSourceOption>,
) -> WorkflowNotificationSource {
    use sha2::{Digest, Sha256};
    let (name, display_name) = naming::app_event_names(
        &route.event_name,
        route
            .source
            .as_ref()
            .map(|source| source.connection_scope.as_str()),
    );
    WorkflowNotificationSource {
        kind: NotificationSourceKind::AppEvent,
        source_id: format!(
            "app_event_{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    kernel,
                    &route.owner_id,
                    &route.installation_id,
                    &route.route_id
                ))
                .expect("identities serialize")
            )
        ),
        owner_user_id: route.owner_id.clone(),
        kernel_id: kernel.into(),
        session_id: route.installation_id.clone(),
        workflow_id: route.route_id.clone(),
        exit_node_id: route.event_name.clone(),
        enabled: true,
        available: true,
        name,
        exit_ordinal: 0,
        display_name,
        options,
    }
}

impl KernelRuntimeOwnedState {
    /// Brings the owner's App event sources in line with the installed Apps: one enabled source
    /// per active route of an active installation (unavailable
    /// when its App's release cannot be read), and a disabled one for each that is gone. A
    /// grant keeps following a disabled source's row, flagged unavailable, until it detaches.
    /// `stored` is the owner's inventory; a source it already holds unchanged is not written.
    pub fn sync_app_event_notification_sources(
        &self,
        owner: &str,
        stored: &[WorkflowNotificationSource],
    ) -> Result<(), DaemonError> {
        let kernel = self.config_projection.snapshot().daemon_id;
        let routes = self
            .durable_state_store
            .owner_app_event_routes(owner)
            .map_err(|error| {
                crate::durable_state::workflow_notifications::error(error.to_string())
            })?;
        let key_of = |source: &WorkflowNotificationSource| {
            (
                source.kernel_id.clone(),
                source.session_id.clone(),
                source.workflow_id.clone(),
                source.exit_node_id.clone(),
            )
        };
        let mut live = std::collections::BTreeSet::new();
        let mut catalogs = std::collections::BTreeMap::new();
        for route in &routes {
            // One App whose release cannot be read lists its own events as unavailable; the
            // owner's other sources keep working.
            let source = match self.app_event_options(owner, route, &mut catalogs) {
                Ok(options) => source_of(&kernel, route, options),
                Err(error) => {
                    crate::logging::warn_with_fields(
                        "daemon.app_event_notification",
                        "an App event source is unavailable",
                        serde_json::json!({
                            "installation_id": route.installation_id,
                            "event": route.event_name,
                            "error": error.to_string(),
                        }),
                    );
                    let mut source = source_of(&kernel, route, Vec::new());
                    source.available = false;
                    source
                }
            };
            live.insert(key_of(&source));
            self.register_notification_source_if_changed(stored, source)?;
        }
        // Also expose every active installation's declared outgoing events as
        // Notification Center sources (`workflow_id = ""`) so person-only
        // subscribers can subscribe with option filters without needing an agent.
        // Paginate with limit 100 (the registry max page size).
        let mut cursor: Option<String> = None;
        loop {
            let Ok(list) =
                self.durable_state_store
                    .list_app_installations(owner, cursor.as_deref(), 100)
            else {
                break;
            };
            for inst in list.installations {
                if inst.active.is_none() {
                    continue;
                }
                let Ok(outgoing) = self
                    .durable_state_store
                    .active_app_outgoing_events(owner, &inst.installation_id)
                else {
                    continue;
                };
                for (event_name, options) in outgoing {
                    use sha2::Digest;
                    let route_id =
                        crate::durable_state::workflow_notifications::app_event::OUTGOING_ROUTE_ID;
                    let app_label = inst
                        .data_release()
                        .and_then(|data| data.release.display_name.as_deref())
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .unwrap_or(&inst.app_id);
                    let (name, display_name) =
                        naming::app_event_names(&event_name, Some(app_label));
                    let source = WorkflowNotificationSource {
                        kind: NotificationSourceKind::AppEvent,
                        source_id: format!(
                            "app_event_out_{:x}",
                            sha2::Sha256::digest(
                                serde_json::to_vec(&(
                                    "outgoing",
                                    &kernel,
                                    owner,
                                    &inst.installation_id,
                                    &event_name,
                                ))
                                .expect("identities serialize")
                            )
                        ),
                        owner_user_id: owner.to_owned(),
                        kernel_id: kernel.clone(),
                        session_id: inst.installation_id.clone(),
                        workflow_id: route_id.to_owned(),
                        exit_node_id: event_name,
                        enabled: true,
                        available: true,
                        name,
                        exit_ordinal: 0,
                        display_name,
                        options,
                    };
                    live.insert(key_of(&source));
                    self.register_notification_source_if_changed(stored, source)?;
                }
            }
            match list.next_cursor {
                Some(next) if cursor.as_deref() != Some(next.as_str()) => cursor = Some(next),
                _ => break,
            }
        }
        for gone in stored.iter().filter(|source| {
            source.kind == NotificationSourceKind::AppEvent
                && source.enabled
                && !live.contains(&key_of(source))
        }) {
            let mut gone = gone.clone();
            gone.enabled = false;
            self.register_notification_source_if_changed(stored, gone)?;
        }
        Ok(())
    }

    /// A generator-fed route offers the options of the publisher schema it pinned when it was
    /// admitted; an owner-fed route those of the App's own incoming event.
    fn app_event_options(
        &self,
        owner: &str,
        route: &InboxRoute,
        catalogs: &mut std::collections::BTreeMap<
            String,
            std::sync::Arc<chariox_app_runtime::app_inbox::IncomingCatalog>,
        >,
    ) -> Result<Vec<NotificationSourceOption>, DaemonError> {
        let invalid = |error: String| {
            crate::durable_state::workflow_notifications::error(format!(
                "App event {} declares unusable options: {error}",
                route.event_name
            ))
        };
        if let Some(source) = &route.source {
            let Some(schema) = &source.payload_schema_json else {
                return Ok(Vec::new());
            };
            let schema: serde_json::Value =
                serde_json::from_str(schema).map_err(|error| invalid(error.to_string()))?;
            return chariox_app_package::event_options(&schema)
                .map_err(|error| invalid(error.to_string()));
        }
        if !catalogs.contains_key(&route.installation_id) {
            let (_, catalog) = self
                .durable_state_store
                .active_app_incoming_catalog(owner, &route.installation_id)
                .map_err(|error| {
                    crate::durable_state::workflow_notifications::error(format!(
                        "App event {} cannot list its options: the App's active release could not be read ({error:?}). Update or reinstall the App.",
                        route.event_name
                    ))
                })?;
            catalogs.insert(route.installation_id.clone(), catalog);
        }
        Ok(catalogs[&route.installation_id]
            .options(&route.event_name)
            .to_vec())
    }
}
