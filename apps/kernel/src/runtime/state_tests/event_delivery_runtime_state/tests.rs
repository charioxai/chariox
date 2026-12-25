use super::*;
use crate::config::DaemonConfig;
use crate::runtime::router::CommandRouter;
use std::sync::Arc;
use tokio::sync::Mutex;

#[test]
fn account_event_routes_have_distinct_bindings_per_environment_and_kernel() {
    let route = chariox_app_runtime::app_inbox::InboxRoute {
        route_id: "same-route".into(),
        owner_id: "same-user".into(),
        installation_id: "same-installation".into(),
        event_name: "received".into(),
        source_event_type: "dummy.test".into(),
        source_event_version: 1,
        active: true,
        paused: false,
        app_managed: false,
        source: Some(chariox_app_runtime::app_inbox::InboxSource {
            generator_id: "dev.chariox.dummy".into(),
            connection_id: "shared-connection".into(),
            connection_scope: "default".into(),
            filter_json: "null".into(),
            payload_schema_json: None,
            manifest_digest: None,
        }),
    };
    let first = app_route_claim(&route, "owner-1", "kernel-a", "env-a").unwrap();
    let second = app_route_claim(&route, "owner-1", "kernel-b", "env-b").unwrap();
    assert_eq!(
        first.binding_id,
        "app-route-116662a2520eea96003ee8ac8fddaa195de53a0c"
    );
    assert_eq!(first.event_interest_key, second.event_interest_key);
    assert_ne!(first.binding_id, second.binding_id);
    assert_ne!(
        first.binding_id,
        app_route_claim(&route, "owner-1", "kernel-a", "env-b")
            .unwrap()
            .binding_id
    );
    assert_ne!(
        first.binding_id,
        app_route_claim(&route, "owner-1", "kernel-b", "env-a")
            .unwrap()
            .binding_id
    );
}

fn mention_route() -> chariox_app_runtime::app_inbox::InboxRoute {
    chariox_app_runtime::app_inbox::InboxRoute {
        route_id: "mentions".into(),
        owner_id: "local".into(),
        installation_id: "app_slack".into(),
        event_name: "mentioned".into(),
        source_event_type: "app.mentioned".into(),
        source_event_version: 1,
        active: true,
        paused: false,
        app_managed: false,
        source: Some(chariox_app_runtime::app_inbox::InboxSource {
            generator_id: "dev.chariox.slack".into(),
            connection_id: "connection-1".into(),
            connection_scope: "team:T1".into(),
            filter_json: "null".into(),
            payload_schema_json: None,
            manifest_digest: None,
        }),
    }
}

const OWNER: &str = "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f";

fn activate_mention_installation(runtime: &KernelRuntimeState) {
    rusqlite::Connection::open(runtime.owned.durable_state_store.path())
            .unwrap()
            .execute_batch(
                "INSERT INTO app_installations(installation_id,app_id,owner_id,generation,allocated_generation,active_json)
                 VALUES('app_slack','dev.chariox.slack-app','local',1,1,'{}')",
            )
            .unwrap();
}

/// A kernel holding the mention route of an installation (not yet active) and,
/// when given, the record of its connection under that event owner.
fn runtime_with_mention_route(event_owner_id: Option<&str>) -> KernelRuntimeState {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let runtime =
        CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1).runtime_state();
    runtime
        .owned
        .durable_state_store
        .app_inbox(
            crate::durable_state::app_inbox::AppInboxOperation::CreateRoute {
                route: mention_route(),
                now_ms: 1,
            },
        )
        .unwrap();
    if let Some(event_owner_id) = event_owner_id {
        runtime
            .event_connection_registry()
            .upsert(
                "local",
                event_owner_id,
                chariox_event_protocol::AegsConnectionSummary {
                    generator_id: "dev.chariox.slack".into(),
                    connection_id: "connection-1".into(),
                    status: chariox_event_protocol::AegsConnectionStatus::Ready,
                    metadata: serde_json::json!({}),
                    expires_at_ms: None,
                    updated_at_ms: 1,
                },
            )
            .unwrap();
    }
    runtime
}

/// The claims of one generator across the owners that carry them.
fn claims_of<'a>(
    sets: &'a BTreeMap<EventClaimSet, Vec<chariox_event_protocol::AegsSubscriptionClaim>>,
    generator_id: &str,
) -> Vec<&'a chariox_event_protocol::AegsSubscriptionClaim> {
    sets.iter()
        .filter(|(set, _)| set.generator_id == generator_id)
        .flat_map(|(_, claims)| claims)
        .collect()
}

fn only_binding_id(runtime: &KernelRuntimeState, kernel_id: &str) -> String {
    let claims = runtime
        .event_generator_subscription_claims(kernel_id, "default")
        .unwrap();
    let claims = claims_of(&claims, "dev.chariox.slack");
    assert_eq!(claims.len(), 1);
    claims[0].binding_id.clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_binding_id_depends_on_the_connections_secret_owner_id() {
    let first = runtime_with_mention_route(Some(OWNER));
    let second = runtime_with_mention_route(Some("a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1"));
    activate_mention_installation(&first);
    activate_mention_installation(&second);
    // Same user, installation, route, kernel and environment: only the
    // owner the connection record carries differs. A kernel that knows
    // every other id cannot name this binding.
    assert_ne!(
        only_binding_id(&first, "kernel-1"),
        only_binding_id(&second, "kernel-1")
    );
    // A copy of the record on another kernel names its own binding.
    assert_ne!(
        only_binding_id(&first, "kernel-1"),
        only_binding_id(&first, "kernel-2")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_whose_connection_record_is_gone_is_not_claimed() {
    let runtime = runtime_with_mention_route(None);
    activate_mention_installation(&runtime);
    assert!(runtime
        .event_generator_subscription_claims("kernel-1", "default")
        .unwrap()
        .is_empty());
    let resumes = runtime
        .event_delivery_resumes("kernel-1", "default")
        .unwrap();
    assert!(resumes[0].routes.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn app_routes_from_generators_are_claimed_and_unroutable_deliveries_are_acknowledged() {
    let runtime = runtime_with_mention_route(Some(OWNER));
    let route = mention_route();
    let binding_id = delivery_binding_id(&route, OWNER, "kernel-1", "default");
    // Only an active installation's routes are claimed.
    let before = runtime
        .event_generator_subscription_claims("kernel-1", "default")
        .unwrap();
    assert!(claims_of(&before, "dev.chariox.slack").is_empty());
    activate_mention_installation(&runtime);
    let claims = runtime
        .event_generator_subscription_claims("kernel-1", "default")
        .unwrap();
    let claim = claims_of(&claims, "dev.chariox.slack")[0];
    assert_eq!(
        (
            claim.binding_id.as_str(),
            claim.connection_id.as_str(),
            claim.event_type.as_str(),
            claim.active
        ),
        (binding_id.as_str(), "connection-1", "app.mentioned", true)
    );
    let resumes = runtime
        .event_delivery_resumes("kernel-1", "default")
        .unwrap();
    let routes = &resumes
        .iter()
        .find(|resume| resume.environment_id == "default")
        .unwrap()
        .routes;
    assert_eq!(routes.len(), 1);
    assert_eq!(
        (
            routes[0].binding_id.as_str(),
            routes[0].endpoint_id.as_str()
        ),
        (
            delivery_binding_id(&route, OWNER, "kernel-1", "default").as_str(),
            "mentions"
        )
    );
    let claim_binding_id = routes[0].binding_id.clone();
    assert_eq!(routes[0].event_interest_key, claim.event_interest_key);
    assert_eq!(runtime.active_app_route_count(), 1);
    // A delivery that can never land (unknown route, wrong event type, a
    // retired direct workflow binding) is acknowledged, not retried
    // forever; the App is never reached.
    let delivery =
        |binding_id: &str, event_type: &str| chariox_event_protocol::EventDeliveryEnvelope {
            delivery_id: format!("delivery-{event_type}"),
            binding_id: binding_id.into(),
            event_type: event_type.into(),
            event_type_version: 1,
            occurrence_id: "occurrence-1".into(),
            occurred_at: "2026-09-26T00:00:00.000Z".into(),
            prompt: "hello".into(),
            data: None,
            artifacts: Vec::new(),
            metadata: serde_json::Value::Null,
            reply_context: None,
            expires_at_ms: u64::MAX,
        };
    let accepted = tokio::task::spawn_blocking({
        let runtime = runtime.clone();
        move || {
            (
                runtime.accept_app_event_delivery(
                    delivery("app-route-missing", "app.mentioned"),
                    "kernel-1",
                    "default",
                ),
                runtime.accept_app_event_delivery(
                    delivery(&claim_binding_id, "reaction.added"),
                    "kernel-1",
                    "default",
                ),
                runtime.accept_event_delivery(
                    delivery("binding-retired", "app.mentioned"),
                    "kernel-1",
                    "default",
                ),
            )
        }
    })
    .await
    .unwrap();
    assert_eq!(accepted, (Ok(()), Ok(()), Ok(())));
}
