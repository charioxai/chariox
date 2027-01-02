//! Protocol 1011: an App with `eventRouting` configures the path for itself.
//! The fixture App stands in for the GitHub App (its manifest declares the
//! generator through `connections`; the seam's own declaration is passed as the
//! scope the broker builds from the signed manifest). The generator, event
//! delivery service and kernel are the real ones of the other event-path drills.
use super::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::runtime::state::{Acting, RouteSpec, RoutingError, RoutingScope};
use chariox_app_package::EventRouting;

struct Fixture {
    services: Option<Services>,
    config: crate::config::DaemonConfig,
    router: CommandRouter,
    sessions: Vec<(String, String)>,
    agent: String,
    _cleanup: WorkerCleanup,
    _scratch: Scratch,
}

impl Fixture {
    async fn new() -> Self {
        let root =
            std::env::temp_dir().join(format!("chariox-route-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&root).unwrap();
        let scratch = Scratch(root.clone());
        let services = Services::new(&root).await;
        let config = test_config(&root, &services);
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let cleanup = WorkerCleanup(app.app_control_service().lifecycle().clone());
        let store = app.durable_state_store();
        install_fixture_app(&store);
        let sessions = vec![workflow(&mut app, &root.join("workspace/first"), "first")];
        let agent = app.agents().get_session_agents(&sessions[0].0)[0]
            .id()
            .to_owned();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        record_fixture_connection(&router.runtime_state(), &config);
        Self {
            services: Some(services),
            config,
            router,
            sessions,
            agent,
            _cleanup: cleanup,
            _scratch: scratch,
        }
    }

    fn state(&self) -> KernelRuntimeState {
        self.router.runtime_state()
    }

    async fn request(&self, request: LocalDaemonRequest) -> LocalDaemonResponse {
        self.router
            .dispatch(
                KernelCommand::from_local_request(
                    format!("req-{}", rand::random::<u64>()),
                    None,
                    None,
                    &request,
                ),
                request,
            )
            .await
            .unwrap()
    }

    async fn grant(&self) {
        let response = self
            .request(LocalDaemonRequest::GrantAppConnection(
                crate::local::GrantAppConnectionRequest {
                    installation_id: "installed".into(),
                    generator_id: GENERATOR.into(),
                    connection_id: "fixture-connection".into(),
                },
            ))
            .await;
        assert!(matches!(
            response,
            LocalDaemonResponse::AppConnections { .. }
        ));
    }

    /// The claims the kernel would send AEDS: one per route that is a source.
    fn claims(&self) -> Vec<(String, bool)> {
        let kernel_id =
            crate::transport::gateway_identity::GatewayIdentity::from_config(&self.config)
                .kernel_id();
        self.state()
            .event_delivery_resumes(&kernel_id, &self.config.event_delivery_environment_id)
            .unwrap()[0]
            .routes
            .iter()
            .map(|route| (route.endpoint_id.clone(), route.active))
            .collect()
    }

    async fn stop(mut self) {
        self.services.take().unwrap().stop().await;
    }
}

fn scope(max_routes: u32) -> RoutingScope {
    RoutingScope {
        owner: "local".into(),
        installation: "installed".into(),
        declared: EventRouting {
            generator: GENERATOR.into(),
            incoming: vec!["received".into()],
            max_routes,
        },
    }
}

fn spec(route_id: &str, repository: &str) -> RouteSpec {
    RouteSpec {
        route_id: route_id.into(),
        event: "received".into(),
        repository: repository.into(),
        source_event_type: "dummy.test".into(),
        source_event_version: 1,
    }
}

#[test]
fn routes_are_the_apps_own_bounded_by_its_grant_and_manifest() {
    on_runtime(routes);
}

async fn routes() {
    let fixture = Fixture::new().await;
    let state = fixture.state();
    let client = crate::runtime::event_catalog_control::AegsManagementHttpClient::default();
    let scope = scope(2);

    // Nothing is routable before the owner grants a connection.
    assert_eq!(
        state
            .app_routing_ensure_route(&client, &scope, spec("r1", "default"))
            .await,
        Err(RoutingError::ConnectionNotGranted)
    );
    let status = state.app_routing_connection_status(&scope).await.unwrap();
    assert_eq!(
        (status.status.as_str(), status.connection_id, status.routes),
        ("not_granted", None, 0)
    );

    fixture.grant().await;
    let status = state.app_routing_connection_status(&scope).await.unwrap();
    assert_eq!(
        (
            status.status.as_str(),
            status.connection_id.as_deref(),
            status.max_routes
        ),
        ("ready", Some("fixture-connection"), 2)
    );

    // A route takes its scope from the generator's own list.
    let first = state
        .app_routing_ensure_route(&client, &scope, spec("r1", "default"))
        .await
        .unwrap();
    assert_eq!((first.repository.as_str(), first.active), ("default", true));
    assert_eq!(fixture.claims(), vec![("r1".to_owned(), true)]);
    // Ensuring again answers the same route; another shape under the id is refused.
    assert_eq!(
        state
            .app_routing_ensure_route(&client, &scope, spec("r1", "default"))
            .await
            .unwrap()
            .route_id,
        "r1"
    );
    let mut other = spec("r1", "default");
    other.source_event_version = 2;
    assert_eq!(
        state.app_routing_ensure_route(&client, &scope, other).await,
        Err(RoutingError::RouteExists)
    );

    // Refused before anything is stored: an event the manifest does not
    // declare, a repository outside the connection, a bad spec.
    let mut undeclared = spec("r2", "default");
    undeclared.event = "changed".into();
    assert_eq!(
        state
            .app_routing_ensure_route(&client, &scope, undeclared)
            .await,
        Err(RoutingError::EventNotDeclared)
    );
    assert_eq!(
        state
            .app_routing_ensure_route(&client, &scope, spec("r2", "elsewhere"))
            .await,
        Err(RoutingError::RepositoryNotInConnection)
    );
    assert_eq!(
        state
            .app_routing_ensure_route(&client, &scope, spec("", "default"))
            .await,
        Err(RoutingError::InvalidArgument)
    );
    assert_eq!(fixture.claims().len(), 1);

    // The owner's hand-made route is neither the App's to change nor counted
    // against its limit.
    assert!(matches!(
        route(&fixture.router, "manual", Value::Null).await.unwrap(),
        LocalDaemonResponse::AppInboxRoutes { .. }
    ));
    assert_eq!(
        state.app_routing_list_routes(&scope).await.unwrap().len(),
        1
    );
    assert_eq!(
        state.app_routing_remove_route(&scope, "manual").await,
        Err(RoutingError::RouteNotFound)
    );
    assert_eq!(
        state
            .app_routing_set_route_active(&scope, "manual", false)
            .await,
        Err(RoutingError::RouteNotFound)
    );

    // Two routes fill the manifest's limit; a third is refused.
    state
        .app_routing_ensure_route(&client, &scope, spec("r2", "second"))
        .await
        .unwrap();
    assert_eq!(
        state
            .app_routing_ensure_route(&client, &scope, spec("r3", "default"))
            .await,
        Err(RoutingError::RouteLimit)
    );

    // Pause: claimed inactive and takes nothing; resume takes occurrences again.
    let paused = state
        .app_routing_set_route_active(&scope, "r1", false)
        .await
        .unwrap();
    assert!(!paused.active);
    assert!(fixture.claims().contains(&("r1".to_owned(), false)));
    assert!(state
        .accept_app_inbox_occurrence("local", "installed", "r1", "occ-1", json!({"text":"x"}))
        .await
        .is_err());
    let resumed = state
        .app_routing_set_route_active(&scope, "r1", true)
        .await
        .unwrap();
    assert!(resumed.active);
    assert!(fixture.claims().contains(&("r1".to_owned(), true)));
    assert!(state
        .accept_app_inbox_occurrence("local", "installed", "r1", "occ-2", json!({"text":"x"}))
        .await
        .is_ok());

    // Removing frees the slot.
    state.app_routing_remove_route(&scope, "r2").await.unwrap();
    assert_eq!(
        state
            .app_routing_ensure_route(&client, &scope, spec("r3", "second"))
            .await
            .unwrap()
            .route_id,
        "r3"
    );

    // Revoking the grant ends the App's routes and leaves the owner's.
    let response = fixture
        .request(LocalDaemonRequest::RevokeAppConnection(
            crate::local::RevokeAppConnectionRequest {
                installation_id: "installed".into(),
                connection_id: "fixture-connection".into(),
            },
        ))
        .await;
    assert!(matches!(
        response,
        LocalDaemonResponse::AppConnections { .. }
    ));
    assert!(state
        .app_routing_list_routes(&scope)
        .await
        .unwrap()
        .is_empty());
    let left: Vec<_> = fixture.claims().into_iter().map(|claim| claim.0).collect();
    assert_eq!(left, vec!["manual".to_owned()]);
    assert_eq!(
        state
            .app_routing_ensure_route(&client, &scope, spec("r1", "default"))
            .await,
        Err(RoutingError::ConnectionNotGranted)
    );
    fixture.stop().await;
}

#[test]
fn schedule_routes_do_not_collide_with_event_routing_quota_listing_or_removal() {
    on_runtime(schedule_routes_isolated_from_event_routing);
}

async fn schedule_routes_isolated_from_event_routing() {
    let fixture = Fixture::new().await;
    let state = fixture.state();
    let client = crate::runtime::event_catalog_control::AegsManagementHttpClient::default();
    let scope = scope(1);
    fixture.grant().await;

    // Seed two synthetic `sched:*` routes (`app_managed: true`, `source: None`)
    // owned by `capabilities.schedules`, exceeding `capabilities.eventRouting.max_routes = 1`.
    for schedule_id in ["sched:s1", "sched:s2"] {
        state
            .durable_state_store()
            .app_inbox(
                crate::durable_state::app_inbox::AppInboxOperation::CreateRoute {
                    route: chariox_app_runtime::app_inbox::InboxRoute {
                        route_id: schedule_id.into(),
                        owner_id: "local".into(),
                        installation_id: "installed".into(),
                        event_name: "received".into(),
                        source_event_type: "chariox.schedule".into(),
                        source_event_version: 1,
                        active: true,
                        paused: false,
                        app_managed: true,
                        source: None,
                    },
                    now_ms: 1_000,
                },
            )
            .unwrap();
    }

    // `routing.list_routes` and `routing.connection_status` must not expose `sched:*` routes.
    assert!(
        state
            .app_routing_list_routes(&scope)
            .await
            .unwrap()
            .is_empty(),
        "sched:* routes must not appear in routing.list_routes"
    );
    let status = state.app_routing_connection_status(&scope).await.unwrap();
    assert_eq!(
        status.routes, 0,
        "sched:* routes must not count toward routing status"
    );

    // `routing.remove_route` and `routing.set_route_active` must refuse `sched:*` routes.
    assert_eq!(
        state.app_routing_remove_route(&scope, "sched:s1").await,
        Err(RoutingError::RouteNotFound)
    );
    assert_eq!(
        state
            .app_routing_set_route_active(&scope, "sched:s1", false)
            .await,
        Err(RoutingError::RouteNotFound)
    );

    // `routing.ensure_route` must still succeed up to `max_routes = 1` despite 2 `sched:*` routes.
    let created = state
        .app_routing_ensure_route(&client, &scope, spec("r1", "default"))
        .await
        .unwrap();
    assert_eq!(created.route_id, "r1");
    assert_eq!(
        state.app_routing_list_routes(&scope).await.unwrap().len(),
        1
    );
    assert_eq!(
        state
            .app_routing_connection_status(&scope)
            .await
            .unwrap()
            .routes,
        1
    );
    // A second generator route hits `max_routes = 1`.
    assert_eq!(
        state
            .app_routing_ensure_route(&client, &scope, spec("r2", "second"))
            .await,
        Err(RoutingError::RouteLimit)
    );

    fixture.stop().await;
}

#[test]
fn authorization_and_resources_come_from_the_granted_connection_only() {
    on_runtime(authorization);
}

async fn authorization() {
    let fixture = Fixture::new().await;
    let state = fixture.state();
    let client = crate::runtime::event_catalog_control::AegsManagementHttpClient::default();
    let scope = scope(5);
    assert_eq!(
        state
            .app_routing_connection_resources(&client, &scope, None, None, 10)
            .await
            .unwrap_err(),
        RoutingError::ConnectionNotGranted
    );
    let (id, url) = state
        .app_routing_start_authorization(&client, &scope, None)
        .await
        .map(|(_, url)| ("started", url))
        .unwrap();
    assert_eq!(id, "started");
    assert!(url.starts_with("https://provider.example/consent"));
    fixture.grant().await;
    let page = state
        .app_routing_connection_resources(&client, &scope, Some("alpha".into()), None, 10)
        .await
        .unwrap();
    assert_eq!(
        page.resources
            .iter()
            .map(|resource| resource.connection_scope.as_str())
            .collect::<Vec<_>>(),
        ["default", "second"]
    );
    fixture.stop().await;
}

#[test]
fn an_agent_binds_only_itself_and_a_person_chooses_workflows() {
    on_runtime(targets);
}

async fn targets() {
    let fixture = Fixture::new().await;
    let state = fixture.state();
    let scope = scope(5);
    let agent = fixture.agent.clone();
    let (session, publication) = fixture.sessions[0].clone();

    // The caller record is the kernel's: two agents at once name nobody, and a
    // person's call that overlaps an agent's gives the agent no more.
    let agent_call = json!({"kind":"agent","id":agent});
    let person_call = json!({"kind":"human","id":"local"});
    let approved = state.app_control().approved_operations();
    assert_eq!(
        Acting::of(std::slice::from_ref(&agent_call), approved),
        Ok(Acting::Agent(agent.clone()))
    );
    assert_eq!(
        Acting::of(std::slice::from_ref(&person_call), approved),
        Ok(Acting::Person)
    );
    assert_eq!(
        Acting::of(&[person_call.clone(), agent_call.clone()], approved),
        Ok(Acting::Agent(agent.clone()))
    );
    assert_eq!(
        Acting::of(
            &[agent_call.clone(), json!({"kind":"agent","id":"other"})],
            approved
        ),
        Err(RoutingError::NotAllowed)
    );
    assert_eq!(Acting::of(&[], approved), Err(RoutingError::NotAllowed));
    assert_eq!(
        Acting::of(&[json!({"kind":"background","id":"wake"})], approved),
        Ok(Acting::Background)
    );

    let me = Acting::Agent(agent.clone());
    let person = Acting::Person;
    // An agent binds itself, once; another agent or an undeclared event is refused.
    let bound = state
        .app_routing_bind_agent(&scope, &me, "changed".into(), None)
        .await
        .unwrap();
    assert_eq!(
        (bound.kind, bound.agent_id.as_deref()),
        ("agent", Some(agent.as_str()))
    );
    assert_eq!(
        state
            .app_routing_bind_agent(&scope, &me, "changed".into(), Some(agent.clone()))
            .await
            .unwrap()
            .automation_id,
        bound.automation_id
    );
    assert_eq!(
        state
            .app_routing_bind_agent(&scope, &me, "changed".into(), Some("someone-else".into()))
            .await,
        Err(RoutingError::NotAllowed)
    );
    assert_eq!(
        state
            .app_routing_bind_agent(&scope, &me, "unknown_event".into(), None)
            .await,
        Err(RoutingError::EventNotDeclared)
    );
    assert_eq!(
        state
            .app_routing_bind_agent(&scope, &person, "changed".into(), None)
            .await,
        Err(RoutingError::InvalidArgument)
    );
    // A person may name the agent.
    assert_eq!(
        state
            .app_routing_bind_agent(&scope, &person, "changed".into(), Some(agent.clone()))
            .await
            .unwrap()
            .automation_id,
        bound.automation_id
    );

    // A workflow target is a person's choice, never an agent's.
    assert_eq!(
        state
            .app_routing_bind_workflow(
                &scope,
                &me,
                "changed".into(),
                session.clone(),
                publication.clone(),
                None
            )
            .await,
        Err(RoutingError::NotAllowed)
    );
    let workflow = state
        .app_routing_bind_workflow(
            &scope,
            &person,
            "changed".into(),
            session.clone(),
            publication.clone(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(workflow.kind, "workflow");
    let listed = state.app_routing_list_targets(&scope).await.unwrap();
    assert_eq!(listed.len(), 2);
    let known = listed
        .iter()
        .find(|entry| entry.automation_id == bound.automation_id)
        .unwrap();
    assert_eq!(
        known.agent_label,
        Some(state.app_prompt_agent_label(&agent))
    );
    assert!(listed
        .iter()
        .find(|entry| entry.kind == "workflow")
        .unwrap()
        .agent_label
        .is_none());

    // An agent ends only its own target; a person ends any.
    assert_eq!(
        state
            .app_routing_unbind_target(&scope, &me, &workflow.automation_id)
            .await,
        Err(RoutingError::NotAllowed)
    );
    assert_eq!(
        state
            .app_routing_unbind_target(
                &scope,
                &Acting::Agent("someone-else".into()),
                &bound.automation_id
            )
            .await,
        Err(RoutingError::NotAllowed)
    );
    state
        .app_routing_unbind_target(&scope, &me, &bound.automation_id)
        .await
        .unwrap();
    state
        .app_routing_unbind_target(&scope, &person, &workflow.automation_id)
        .await
        .unwrap();
    assert!(state
        .app_routing_list_targets(&scope)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        state
            .app_routing_unbind_target(&scope, &person, &workflow.automation_id)
            .await,
        Err(RoutingError::TargetNotFound)
    );
    fixture.stop().await;
}

#[test]
fn binding_a_publication_that_does_not_exist_says_the_target_is_not_found() {
    on_runtime(unknown_publication);
}

/// Row 1115: a person's binding to a publication that was deleted (or never existed) is
/// refused as not found, not answered with a retryable storage failure.
async fn unknown_publication() {
    let fixture = Fixture::new().await;
    let state = fixture.state();
    let (session, _) = fixture.sessions[0].clone();
    assert_eq!(
        state
            .app_routing_bind_workflow(
                &scope(5),
                &Acting::Person,
                "changed".into(),
                session,
                "01a1cf23681a0003".into(),
                None,
            )
            .await,
        Err(RoutingError::TargetNotFound)
    );
    fixture.stop().await;
}

#[test]
fn a_call_a_person_approved_acts_for_the_person_and_a_background_call_only_cleans_up() {
    on_runtime(approved_and_background);
}

async fn approved_and_background() {
    let fixture = Fixture::new().await;
    let state = fixture.state();
    let scope = scope(6);
    let agent = fixture.agent.clone();
    let (session, publication) = fixture.sessions[0].clone();
    let operations = state.app_control().approved_operations();
    let call = |operation: &str| json!({"kind":"agent","id":agent,"operation_id":operation});

    // The approval belongs to one operation: another call of the same agent, or one
    // that overlaps it, is still the agent's own.
    let approval = operations.approve("op-approved");
    let approved = Acting::of(&[call("op-approved")], operations).unwrap();
    assert_eq!(approved, Acting::Approved(agent.clone()));
    assert_eq!(
        Acting::of(&[call("op-other")], operations),
        Ok(Acting::Agent(agent.clone()))
    );
    assert_eq!(
        Acting::of(&[call("op-approved"), call("op-other")], operations),
        Ok(Acting::Agent(agent.clone()))
    );
    assert_eq!(
        Acting::of(
            &[call("op-approved"), json!({"kind":"human","id":"local"})],
            operations
        ),
        Ok(approved.clone())
    );

    // Approved, an agent names a workflow, which an agent alone never does.
    let alone = Acting::Agent(agent.clone());
    assert_eq!(
        state
            .app_routing_bind_workflow(
                &scope,
                &alone,
                "changed".into(),
                session.clone(),
                publication.clone(),
                None
            )
            .await,
        Err(RoutingError::NotAllowed)
    );
    let workflow = state
        .app_routing_bind_workflow(
            &scope,
            &approved,
            "changed".into(),
            session.clone(),
            publication.clone(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(workflow.kind, "workflow");
    // An approved call naming no agent binds its own; naming one, that one.
    let own = state
        .app_routing_bind_agent(&scope, &approved, "changed".into(), None)
        .await
        .unwrap();
    assert_eq!(own.agent_id.as_deref(), Some(agent.as_str()));
    assert_eq!(
        state
            .app_routing_bind_agent(&scope, &approved, "changed".into(), Some(agent.clone()))
            .await
            .unwrap()
            .automation_id,
        own.automation_id
    );
    assert_eq!(
        state
            .app_routing_bind_agent(
                &scope,
                &alone,
                "changed".into(),
                Some("someone-else".into())
            )
            .await,
        Err(RoutingError::NotAllowed)
    );
    assert_eq!(
        state
            .app_routing_bind_agent(
                &scope,
                &approved,
                "changed".into(),
                Some("someone-else".into())
            )
            .await,
        Err(RoutingError::TargetNotFound)
    );
    // The approval ends with the call.
    drop(approval);
    assert_eq!(
        Acting::of(&[call("op-approved")], operations),
        Ok(Acting::Agent(agent.clone()))
    );

    // A background call (an event or a wake the App handles) ends targets to clean up and
    // never starts one.
    let background = Acting::of(&[json!({"kind":"background","id":"delivery"})], operations);
    let background = background.unwrap();
    assert_eq!(background, Acting::Background);
    assert_eq!(
        state
            .app_routing_bind_agent(&scope, &background, "changed".into(), None)
            .await,
        Err(RoutingError::NotAllowed)
    );
    assert_eq!(
        state
            .app_routing_bind_workflow(
                &scope,
                &background,
                "changed".into(),
                session.clone(),
                publication.clone(),
                None
            )
            .await,
        Err(RoutingError::NotAllowed)
    );
    state
        .app_routing_unbind_target(&scope, &background, &workflow.automation_id)
        .await
        .unwrap();
    state
        .app_routing_unbind_target(&scope, &background, &own.automation_id)
        .await
        .unwrap();
    assert!(state
        .app_routing_list_targets(&scope)
        .await
        .unwrap()
        .is_empty());
    fixture.stop().await;
}

#[test]
fn an_explicit_notification_names_one_recipient_for_one_call() {
    on_runtime(named_recipient);
}

async fn named_recipient() {
    let fixture = Fixture::new().await;
    let state = fixture.state();
    let operations = state.app_control().approved_operations();
    let recipient = fixture.agent.clone();
    let (room, publication) = fixture.sessions[0].clone();
    let caller = json!({"kind":"agent","id":"sender","operation_id":"op"});
    let agent = json!({"kind":"agent","agentId":recipient,"displayName":"Garden"});
    let flow = json!({"kind":"workflow","sessionId":room,"publicationRef":publication});
    let resolve = |target: &Value| {
        Acting::for_recipient(std::slice::from_ref(&caller), operations, target).unwrap()
    };
    let ordinary = Acting::Agent("sender".into());
    let input = json!({"target":agent});
    let _watch = operations.recipient("op", "watch_pull_request", &input);
    assert_eq!(resolve(&agent), ordinary);
    let held = operations.recipient("op", "create_subscription_for_others", &input);
    assert!(!operations.covers("op"));
    assert_eq!(resolve(&flow), ordinary);
    assert_eq!(
        resolve(&json!({"kind":"agent","agentId":"other"})),
        ordinary
    );
    let concurrent = json!({"kind":"agent","id":"sender","operation_id":"other"});
    assert_eq!(
        Acting::for_recipient(&[caller.clone(), concurrent], operations, &agent).unwrap(),
        ordinary
    );
    let bound = state
        .app_routing_bind_agent(
            &scope(5),
            &resolve(&agent),
            "changed".into(),
            Some(recipient.clone()),
        )
        .await
        .unwrap();
    assert_eq!(bound.agent_id.as_deref(), Some(recipient.as_str()));
    drop(held);
    assert_eq!(resolve(&agent), ordinary);
    let _held = operations.recipient(
        "op",
        "update_subscription_for_others",
        &json!({"target":flow}),
    );
    let mut other_queue = flow.clone();
    other_queue["queueRef"] = json!("another");
    assert_eq!(resolve(&other_queue), ordinary);
    let bound = state
        .app_routing_bind_workflow(
            &scope(5),
            &resolve(&flow),
            "changed".into(),
            room,
            publication,
            None,
        )
        .await
        .unwrap();
    assert_eq!(bound.kind, "workflow");
    fixture.stop().await;
}
