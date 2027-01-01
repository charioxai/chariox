use super::*;

mod feeds;

/// What one AEGS reconciliation claims: a generator's subscriptions under one
/// event owner, named by the connection records that carry that owner.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct EventClaimSet {
    pub generator_id: String,
    pub owner_id: String,
}

impl KernelRuntimeState {
    /// Err when the App routes could not be read: the caller skips this round
    /// rather than publish an authoritative set without them.
    pub fn event_generator_subscription_claims(
        &self,
        kernel_id: &str,
        environment_id: &str,
    ) -> Result<BTreeMap<EventClaimSet, Vec<chariox_event_protocol::AegsSubscriptionClaim>>, String>
    {
        // One claim set per generator and record owner, each reconciled under
        // that owner; a record no route uses still gets its (empty) set so a
        // removed route stops being delivered.
        let mut sets =
            BTreeMap::<EventClaimSet, Vec<chariox_event_protocol::AegsSubscriptionClaim>>::new();
        for (generator_id, owner_id) in self
            .event_connection_registry()
            .claimable_generator_owners()
            .map_err(|error| format!("event connection owners could not be read: {error}"))?
        {
            sets.entry(EventClaimSet {
                generator_id,
                owner_id,
            })
            .or_default();
        }
        for (route, event_owner_id) in self.bound_app_event_routes()? {
            let binding_id =
                delivery_binding_id(&route, &event_owner_id, kernel_id, environment_id);
            let Some(claim) = app_route_subscription(&route, binding_id) else {
                continue;
            };
            sets.entry(EventClaimSet {
                generator_id: claim.generator_id.clone(),
                owner_id: event_owner_id,
            })
            .or_default()
            .push(claim);
        }
        for (set, claim) in self.feed_claims(kernel_id, environment_id)? {
            sets.entry(set).or_default().push(claim);
        }
        for claims in sets.values_mut() {
            claims.sort_by(|left, right| left.binding_id.cmp(&right.binding_id));
        }
        Ok(sets)
    }

    /// App inbox routes fed by generator connections (protocol 358), of
    /// active installations only.
    pub fn app_event_routes(
        &self,
    ) -> Result<Vec<chariox_app_runtime::app_inbox::InboxRoute>, String> {
        self.owned
            .durable_state_store
            .app_generator_routes()
            .map_err(|error| format!("App event routes could not be read: {error}"))
    }

    /// The App event routes whose connection this kernel holds a record of,
    /// each with the owner id that record carries. A route whose record is
    /// gone has no owner to name it by, so it is not claimed: the user
    /// connects again.
    pub fn bound_app_event_routes(
        &self,
    ) -> Result<Vec<(chariox_app_runtime::app_inbox::InboxRoute, String)>, String> {
        let registry = self.event_connection_registry();
        let config = self.owned.config_projection.snapshot();
        let mut bound = Vec::new();
        for route in self.app_event_routes()? {
            let Some(source) = route.source.as_ref() else {
                continue;
            };
            let owner = registry
                .claimable_event_owner_id(
                    &crate::event_connection::event_connection_user_id(&config, &route.owner_id),
                    &source.connection_id,
                )
                .map_err(|error| format!("event connection owners could not be read: {error}"))?;
            if let Some(owner) = owner {
                bound.push((route, owner));
            }
        }
        Ok(bound)
    }

    pub fn active_event_route_count(&self) -> usize {
        let feed = self.feed_connection().unwrap_or_else(|error| {
            crate::logging::warn_with_fields(
                "daemon.event_delivery",
                "Feed routes could not be read for the delivery status",
                serde_json::json!({ "error": error }),
            );
            None
        });
        self.active_app_route_count() + feed.map_or(0, |_| feeds::EVENTS.len())
    }

    /// Active App inbox routes fed by an event generator; 0, with a warning,
    /// when they cannot be read.
    pub fn active_app_route_count(&self) -> usize {
        self.app_event_routes()
            .unwrap_or_else(|error| {
                crate::logging::warn_with_fields(
                    "daemon.event_delivery",
                    "App event routes could not be read for the delivery status",
                    serde_json::json!({ "error": error }),
                );
                Vec::new()
            })
            .iter()
            .filter_map(|route| app_route_subscription(route, route.binding_id()))
            .filter(|claim| claim.active)
            .count()
    }

    /// The App inbox routes and connection grants that use one of the
    /// person's event connections. `owner_id` is the record owner; routes and
    /// grants keep the owner that created them, so both are compared mapped.
    pub fn event_connection_dependencies(
        &self,
        owner_id: &str,
        connection_id: &str,
    ) -> Result<Vec<crate::local::EventConnectionDependency>, String> {
        let config = self.owned.config_projection.snapshot();
        let is_record_owner = |app_owner: &str| {
            crate::event_connection::event_connection_user_id(&config, app_owner) == owner_id
        };
        let mut dependencies = self
            .app_event_routes()?
            .into_iter()
            .filter(|route| {
                is_record_owner(&route.owner_id)
                    && route
                        .source
                        .as_ref()
                        .is_some_and(|source| source.connection_id == connection_id)
            })
            .map(|route| {
                let active = route.admits();
                crate::local::EventConnectionDependency {
                    installation_id: route.installation_id,
                    route_id: Some(route.route_id),
                    active,
                }
            })
            .collect::<Vec<_>>();
        let grantees = self
            .owned
            .durable_state_store
            .app_connection_grantees(connection_id)
            .map_err(|code| format!("App connection grants could not be read: {code}"))?;
        dependencies.extend(
            grantees
                .into_iter()
                .filter(|(grant_owner, _)| is_record_owner(grant_owner))
                .map(
                    |(_, installation_id)| crate::local::EventConnectionDependency {
                        installation_id,
                        route_id: None,
                        active: true,
                    },
                ),
        );
        Ok(dependencies)
    }

    /// App and feed deliveries share the default environment.
    pub fn event_delivery_resumes(
        &self,
        kernel_id: &str,
        default_environment_id: &str,
    ) -> Result<Vec<chariox_event_protocol::KernelEnvironmentResume>, String> {
        let mut routes: Vec<_> = self
            .bound_app_event_routes()?
            .iter()
            .filter_map(|(route, event_owner_id)| {
                app_route_claim(route, event_owner_id, kernel_id, default_environment_id)
            })
            .collect();
        for (_, claim) in self.feed_claims(kernel_id, default_environment_id)? {
            routes.push(chariox_event_protocol::EnvironmentRouteClaim {
                environment_id: default_environment_id.into(),
                event_interest_key: claim.event_interest_key,
                kernel_id: kernel_id.into(),
                publication_id: claim.generator_id,
                binding_id: claim.binding_id,
                endpoint_id: claim.event_type,
                queue_ref: None,
                binding_revision: claim.revision,
                active: true,
            });
        }
        Ok(vec![chariox_event_protocol::KernelEnvironmentResume {
            environment_id: default_environment_id.to_owned(),
            last_accepted_delivery_id: None,
            routes,
        }])
    }

    /// An App route has no status to mark; its owner sees no deliveries, and
    /// the log names the route that holds the interest.
    pub fn apply_event_route_conflicts(
        &self,
        conflicts: &[chariox_event_protocol::EventRouteConflict],
    ) {
        for conflict in conflicts {
            crate::logging::warn_with_fields(
                "daemon.event_delivery",
                "event route conflicts with another route",
                serde_json::json!({ "conflict": conflict }),
            );
        }
    }

    /// Each route family validates its own live binding before accepting data.
    pub fn accept_event_delivery(
        &self,
        delivery: chariox_event_protocol::EventDeliveryEnvelope,
        kernel_id: &str,
        environment_id: &str,
    ) -> Result<(), String> {
        if delivery.binding_id.starts_with("app-route-") {
            return self.accept_app_event_delivery(delivery, kernel_id, environment_id);
        }
        if delivery.binding_id.starts_with("feed-route-") {
            return self.accept_feed_delivery(delivery, kernel_id, environment_id);
        }
        refused(&delivery, "direct workflow event bindings are retired")
    }

    /// Protocol 358: an occurrence for an App inbox route. Returns Ok when
    /// the source may be acknowledged: the occurrence is durably in the
    /// App's inbox (or already was), or it can never be (the route is gone,
    /// or the payload does not match the App's signed schema); Err leaves it
    /// unacknowledged so the event service retries.
    pub fn accept_app_event_delivery(
        &self,
        delivery: chariox_event_protocol::EventDeliveryEnvelope,
        kernel_id: &str,
        environment_id: &str,
    ) -> Result<(), String> {
        delivery.validate(crate::session::unix_epoch_ms())?;
        let Some((route, _)) =
            self.bound_app_event_routes()?
                .into_iter()
                .find(|(route, event_owner_id)| {
                    delivery_binding_id(route, event_owner_id, kernel_id, environment_id)
                        == delivery.binding_id
                })
        else {
            return refused(&delivery, "the App inbox route no longer exists");
        };
        let Some(source) = route.source.as_ref() else {
            return refused(&delivery, "the App inbox route has no event source");
        };
        if !route.admits() {
            return refused(&delivery, "the App inbox route is paused or inactive");
        }
        if route.source_event_type != delivery.event_type
            || route.source_event_version != delivery.event_type_version
        {
            return refused(&delivery, "the occurrence is not the route's event type");
        }
        let schema = source
            .payload_schema_json
            .as_deref()
            .map(serde_json::from_str::<serde_json::Value>)
            .transpose()
            .map_err(|_| "stored event schema is invalid".to_string())?;
        if chariox_event_protocol::validate_payload(schema.as_ref(), delivery.data.as_ref())
            .is_err()
        {
            return refused(
                &delivery,
                "the occurrence does not match the pinned publisher payload schema",
            );
        }
        let mut payload = serde_json::json!({
            "source": {
                "generator_id": source.generator_id,
                "connection_id": source.connection_id,
                "event_type": delivery.event_type,
                "event_type_version": delivery.event_type_version,
            },
            "occurred_at": delivery.occurred_at,
            "text": delivery.prompt,
            "metadata": delivery.metadata,
            "artifacts": delivery.artifacts,
            "reply_context": delivery.reply_context,
        });
        if let Some(data) = &delivery.data {
            payload["data"] = data.clone();
            payload["data_schema"] = serde_json::json!({
                "manifest_digest":source.manifest_digest,
                "event_type":delivery.event_type,"version":delivery.event_type_version,
                "sha256":schema.as_ref().map(chariox_event_protocol::payload_schema_digest).transpose()?,
                "schema":schema,
            });
        }
        // Honor the publisher's per-binding audience strictly: evaluate only the filter rule
        // explicitly bound to THIS delivery's route (`delivery.binding_id`), never fanning out
        // onto other bindings or routes.
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        match self.evaluate_route_filter_delivery(
            &route.owner_id,
            &route.installation_id,
            &route.route_id,
            &delivery.event_type,
            Some((source.generator_id.as_str(), source.connection_id.as_str())),
            &payload,
        ) {
            Ok(chariox_app_runtime::scheduled_events::RouteFilterDecision::Suppressed) => {
                return Ok(());
            }
            Ok(_) => {}
            Err(err) => {
                return Err(format!(
                    "App event filter evaluation failed for route {}: {err}",
                    route.route_id
                ));
            }
        }
        let accepted =
            tokio::runtime::Handle::current().block_on(self.accept_app_inbox_occurrence(
                &route.owner_id,
                &route.installation_id,
                &route.route_id,
                &delivery.occurrence_id,
                payload,
            ));
        use crate::local::AppRequestErrorCode::*;
        match accepted {
            Ok(_) => Ok(()),
            // Each code has more than one cause; the reason names them all.
            Err(NotFound) => refused(
                &delivery,
                "the App inbox route or its installation is no longer active",
            ),
            Err(InvalidRequest) => refused(
                &delivery,
                "the occurrence does not fit the App's incoming schema or exceeds the inbox payload size limit",
            ),
            Err(Conflict) => refused(
                &delivery,
                "the occurrence differs from an earlier one, or the App's release cannot be verified",
            ),
            Err(LimitExceeded) => Err(
                "App inbox is full (backpressure active); leaving delivery unacknowledged for retry"
                    .to_string(),
            ),
            Err(code) => Err(format!("App inbox did not accept the occurrence: {code:?}")),
        }
    }
}

pub fn app_route_subscription(
    route: &chariox_app_runtime::app_inbox::InboxRoute,
    binding_id: String,
) -> Option<chariox_event_protocol::AegsSubscriptionClaim> {
    let source = route.source.as_ref()?;
    let filter: serde_json::Value = serde_json::from_str(&source.filter_json).ok()?;
    Some(chariox_event_protocol::AegsSubscriptionClaim {
        binding_id,
        generator_id: source.generator_id.clone(),
        connection_id: source.connection_id.clone(),
        connection_scope: source.connection_scope.clone(),
        event_interest_key: chariox_event_protocol::event_interest_key(
            &source.generator_id,
            &route.source_event_type,
            route.source_event_version,
            &source.connection_scope,
            &filter,
        )
        .ok()?,
        event_type: route.source_event_type.clone(),
        event_type_version: route.source_event_version,
        filter,
        revision: 1,
        active: route.admits(),
    })
}

/// The binding id AEGS subscriptions and AEDS routes name this kernel's copy of
/// an App route by. AEDS keys routes by binding id alone and refuses a second
/// kernel's claim of the same one, so the id includes the kernel and
/// environment: kernels that hold copies of one route, with the same owner,
/// installation and route ids, each get their own delivery of an occurrence.
/// It also includes the owner id of the route's connection, which only the
/// kernels holding that connection's record know: a kernel that learns the
/// binding ids of another user's routes still cannot compute one.
pub fn delivery_binding_id(
    route: &chariox_app_runtime::app_inbox::InboxRoute,
    event_owner_id: &str,
    kernel_id: &str,
    environment_id: &str,
) -> String {
    use sha2::{Digest, Sha256};

    let digest = Sha256::digest(
        format!(
            "{}\0{event_owner_id}\0{kernel_id}\0{environment_id}",
            route.binding_id()
        )
        .as_bytes(),
    );
    format!("app-route-{}", &format!("{digest:x}")[..40])
}

/// AEDS routes by binding: the App route's installation and route stand in
/// for a workflow's publication and endpoint.
pub fn app_route_claim(
    route: &chariox_app_runtime::app_inbox::InboxRoute,
    event_owner_id: &str,
    kernel_id: &str,
    environment_id: &str,
) -> Option<chariox_event_protocol::EnvironmentRouteClaim> {
    let binding_id = delivery_binding_id(route, event_owner_id, kernel_id, environment_id);
    let subscription = app_route_subscription(route, binding_id.clone())?;
    Some(chariox_event_protocol::EnvironmentRouteClaim {
        environment_id: environment_id.to_owned(),
        event_interest_key: subscription.event_interest_key,
        kernel_id: kernel_id.to_owned(),
        publication_id: format!("app-installation-{}", route.installation_id),
        binding_id,
        endpoint_id: route.route_id.clone(),
        queue_ref: None,
        binding_revision: 1,
        active: route.admits(),
    })
}

/// An occurrence no retry can deliver: logged, then acknowledged.
pub fn refused(
    delivery: &chariox_event_protocol::EventDeliveryEnvelope,
    reason: &str,
) -> Result<(), String> {
    crate::logging::warn_with_fields(
        "daemon.event_delivery",
        "event delivery refused",
        serde_json::json!({
            "delivery_id": delivery.delivery_id,
            "binding_id": delivery.binding_id,
            "reason": reason,
        }),
    );
    Ok(())
}
