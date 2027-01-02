use super::personal_update_notice;
use serde_json::json;

fn update(before: &[&str], after: &[&str]) -> String {
    let review = |rights: &[&str]| json!({"displayName":"Meals","authoritySet":rights});
    personal_update_notice(&review(after), &review(before))
}

#[test]
fn action_groups_name_each_consequence() {
    let text = update(
        &[],
        &[
            "agent-actions:orders:spends",
            "agent-actions:alerts:reaches_people",
            "agent-actions:erase:permanent",
            "agent-actions:access:security",
        ],
    );
    for (group, impact) in [
        ("orders", "spend money"),
        ("alerts", "contact people"),
        ("erase", "permanent"),
        ("access", "security"),
    ] {
        assert!(
            text.lines()
                .any(|line| line.contains(group) && line.contains(impact)),
            "{text}"
        );
    }
}

#[test]
fn effects_name_the_destination_account_and_checks() {
    let text = update(
        &[],
        &[
            "route:https://example.org POST /pay bank",
            "critical-route:https://example.org DELETE /invoice billing",
            "verified-route:https://example.org PATCH /account finance",
        ],
    );
    for parts in [
        ["POST", "/pay", "bank"],
        ["DELETE", "/invoice", "billing"],
        ["PATCH", "/account", "finance"],
    ] {
        assert!(
            text.lines()
                .any(|line| line.contains("example.org")
                    && parts.iter().all(|word| line.contains(word))),
            "{text}"
        );
    }
    assert!(
        text.contains("critical") && text.contains("verification"),
        "{text}"
    );
}

#[test]
fn new_methods_and_account_routes_on_an_existing_server() {
    let text = update(&["network:https://example.org GET"], &[
        "network:https://example.org GET", "network:https://example.org POST",
        "credential-route:https://example.org shop POST /items write",
        "credential-route-graphql:https://example.org admin POST /graphql mutation:remove destructive",
    ]);
    assert!(!text.contains("GET"));
    assert!(
        text.contains("POST") && text.contains("example.org"),
        "{text}"
    );
    assert!(
        text.contains("shop") && text.contains("write") && text.contains("/items"),
        "{text}"
    );
    assert!(
        text.contains("admin") && text.contains("remove") && text.contains("destructive"),
        "{text}"
    );
}

#[test]
fn sign_in_names_only_the_added_scope_and_server() {
    let text = update(
        &["sign-in-right:inbox google work read"],
        &[
            "sign-in-right:inbox google work read",
            "sign-in-right:inbox google work send",
            "sign-in-server:inbox google work smtp.example.org:587 starttls",
        ],
    );
    assert!(
        text.contains("Google") && text.contains("work") && text.contains("send"),
        "{text}"
    );
    assert!(
        text.contains("smtp.example.org:587") && text.contains("STARTTLS"),
        "{text}"
    );
    assert!(!text.contains(" read"));
}

#[test]
fn wider_agent_scope_names_the_folders_and_new_provider() {
    let text = update(
        &["harnesses-scope:app_data"],
        &[
            "harnesses-scope:approved_folders",
            "harnesses-provider:example",
        ],
    );
    assert!(
        text.contains("folders") && text.contains("example"),
        "{text}"
    );
}

#[test]
fn timers_name_the_limit_and_the_event() {
    let text = update(
        &["schedules-limit:1"],
        &["schedules-limit:12", "schedules:lunch"],
    );
    assert!(text.contains("12") && text.contains("lunch"), "{text}");
}

#[test]
fn incoming_events_name_the_source_event_and_limit() {
    let text = update(
        &["event-routing-routes:dev.chariox.github 2"],
        &[
            "event-routing-routes:dev.chariox.github 8",
            "event-routing:dev.chariox.github:pull_request",
        ],
    );
    assert!(
        text.contains("GitHub") && text.contains("pull_request") && text.contains('8'),
        "{text}"
    );
}

#[test]
fn workspace_names_the_new_account() {
    let text = update(&["workspace:personal"], &["workspace:business"]);
    assert!(
        text.contains("GitHub") && text.contains("business") && !text.contains("personal"),
        "{text}"
    );
}

#[test]
fn narrowing_lists_does_not_add_authority() {
    let review = |ports: &[u16]| {
        let caps: chariox_app_package::Capabilities = serde_json::from_value(json!({
            "tcp":{"allowedPorts":ports, "allowDynamicHosts":true}
        }))
        .unwrap();
        let rights = chariox_app_runtime::installation::activation::AuthoritySet::of(&caps, &[]);
        json!({"displayName":"Meals","capabilities":caps,"authoritySet":rights})
    };
    assert_eq!(
        personal_update_notice(&review(&[443]), &review(&[443, 993])),
        "Updated Meals."
    );
}
