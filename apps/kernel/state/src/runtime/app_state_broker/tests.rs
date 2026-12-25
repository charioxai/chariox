use super::*;
use chariox_app_runtime::managed_state::{MAX_CHANGES, MAX_CHECKS, MAX_VALUE_BYTES};

pub mod admission;
pub mod events;
pub mod integration;

fn transaction() -> Value {
    json!({"schemaVersion":0,"checks":[],"writes":[]})
}
fn rejection(method: &str, params: Value) -> RemoteError {
    decode::operation(method, params).unwrap_err()
}

#[test]
fn sdk_get_and_transaction_fields_are_exact_and_authority_cannot_be_supplied() {
    assert!(
        matches!(decode::operation("state.get",json!({"key":"status"})).unwrap(),AppStateOperation::Get{key} if key=="status")
    );
    assert!(decode::operation("state.transaction", transaction()).is_ok());
    for field in [
        "owner",
        "installation_id",
        "generation",
        "deadline_ms",
        "path",
        "context",
    ] {
        let mut get = json!({"key":"status"});
        get[field] = json!("spoof");
        assert_eq!(rejection("state.get", get).code, "INVALID_ARGUMENT");
        let mut change = transaction();
        change[field] = json!("spoof");
        assert_eq!(
            rejection("state.transaction", change).code,
            "INVALID_ARGUMENT"
        );
    }
    assert_eq!(
        rejection("worker.ready", json!({})).code,
        "METHOD_NOT_FOUND"
    );
    assert_eq!(rejection("state.get", json!({})).code, "INVALID_ARGUMENT");
    for key in [
        json!(null),
        json!(3),
        json!(""),
        json!("has whitespace"),
        json!("\u{feff}key"),
        json!("x".repeat(129)),
    ] {
        assert_eq!(
            rejection("state.get", json!({"key":key})).code,
            "INVALID_ARGUMENT"
        );
    }
}

#[test]
fn version_null_is_required_and_write_union_never_confuses_null_with_delete() {
    let mut good = transaction();
    good["checks"] = json!([{"key":"status","version":null}]);
    good["writes"] = json!([{"key":"status","value":null},{"key":"old","delete":true}]);
    assert!(decode::operation("state.transaction", good).is_ok());
    for check in [
        json!({"key":"status"}),
        json!({"key":"status","version":0}),
        json!({"key":"status","version":false}),
        json!({"key":"status","version":9_007_199_254_740_992_u64}),
        json!({"key":"status","version":1,"extra":true}),
    ] {
        let mut change = transaction();
        change["checks"] = json!([check]);
        assert_eq!(
            rejection("state.transaction", change).code,
            "INVALID_ARGUMENT"
        );
    }
    for write in [
        json!({"key":"status"}),
        json!({"key":"status","delete":false}),
        json!({"key":"status","delete":null}),
        json!({"key":"status","value":null,"delete":true}),
        json!({"key":"status","value":1,"extra":true}),
    ] {
        let mut change = transaction();
        change["writes"] = json!([write]);
        assert_eq!(
            rejection("state.transaction", change).code,
            "INVALID_ARGUMENT"
        );
    }
    for field in ["schemaVersion", "checks", "writes"] {
        let mut missing = transaction();
        missing.as_object_mut().unwrap().remove(field);
        assert_eq!(
            rejection("state.transaction", missing).code,
            "INVALID_ARGUMENT"
        );
    }
}

#[test]
fn malformed_occurrence_transactions_fail_before_any_state_operation() {
    let mut empty = transaction();
    empty["occurrences"] = json!([]);
    assert!(decode::operation("state.transaction", empty).is_ok());
    let mut nonempty = transaction();
    nonempty["occurrences"] =
        json!([{"automationId":"a","occurrenceId":"o","eventVersion":1,"payload":{}}]);
    assert_eq!(
        rejection("state.transaction", nonempty).code,
        "INVALID_ARGUMENT"
    );
    for invalid in [Value::Null, json!({}), json!("event")] {
        let mut change = transaction();
        change["occurrences"] = invalid;
        assert_eq!(
            rejection("state.transaction", change).code,
            "INVALID_ARGUMENT"
        );
    }
}

#[test]
fn collection_value_and_duplicate_key_bounds_use_managed_state_validation() {
    let mut change = transaction();
    change["checks"] = json!((0..=MAX_CHECKS)
        .map(|n| json!({"key":format!("key-{n}"),"version":null}))
        .collect::<Vec<_>>());
    assert_eq!(
        rejection("state.transaction", change).code,
        "LIMIT_EXCEEDED"
    );
    let mut change = transaction();
    change["writes"] = json!((0..=MAX_CHANGES)
        .map(|n| json!({"key":format!("key-{n}"),"delete":true}))
        .collect::<Vec<_>>());
    assert_eq!(
        rejection("state.transaction", change).code,
        "LIMIT_EXCEEDED"
    );
    let mut change = transaction();
    change["writes"] = json!([{"key":"large","value":"x".repeat(MAX_VALUE_BYTES)}]);
    assert_eq!(
        rejection("state.transaction", change).code,
        "LIMIT_EXCEEDED"
    );
    for field in ["checks", "writes"] {
        let mut change = transaction();
        change[field] = if field == "checks" {
            json!([{"key":"same","version":null},{"key":"same","version":null}])
        } else {
            json!([{"key":"same","delete":true},{"key":"same","value":1}])
        };
        assert_eq!(
            rejection("state.transaction", change).code,
            "INVALID_ARGUMENT"
        );
    }
}

#[test]
fn response_errors_do_not_include_input_values_paths_or_internal_database_details() {
    let secret = "private-secret-/Users/example/credentials";
    let unknown = rejection(secret, json!({"secret":secret}));
    let database = errors::changes(chariox_app_runtime::managed_state::StateError::Database(
        rusqlite::Error::InvalidPath(secret.into()),
    ));
    for error in [
        unknown,
        database,
        errors::stopped(crate::runtime::app_operation_budget::AppOperationStopped::Cancelled),
        errors::stopped(crate::runtime::app_operation_budget::AppOperationStopped::Deadline),
    ] {
        let text = serde_json::to_string(&error).unwrap();
        assert!(!text.contains(secret));
        assert!(error.message.len() < 128);
    }
}

#[test]
fn a_full_outbox_is_retryable_backpressure_that_names_the_outbox() {
    let full = errors::outbox(chariox_app_runtime::app_outbox::OutboxError::Full);
    assert_eq!(full.code, "LIMIT_EXCEEDED");
    assert_eq!(full.retryable, Some(true));
    assert!(
        full.message.contains("event outbox is full"),
        "{}",
        full.message
    );
    assert!(full.message.contains("1024"), "{}", full.message);
    let limit = errors::outbox(chariox_app_runtime::app_outbox::OutboxError::Limit);
    assert_eq!(limit.retryable, Some(false));
}

#[test]
fn commit_window_fields_decode_and_validate_bounds() {
    use chariox_app_runtime::managed_state::CommitWindow;

    let mut bounded = transaction();
    bounded["commitNotBeforeMs"] = json!(1_000_u64);
    bounded["commitBeforeMs"] = json!(5_000_u64);
    let AppStateOperation::Transaction { changes, .. } =
        decode::operation("state.transaction", bounded).unwrap()
    else {
        panic!("expected transaction");
    };
    assert_eq!(
        changes.commit_window(),
        CommitWindow {
            not_before_ms: Some(1_000),
            before_ms: Some(5_000),
        }
    );

    let mut before_only = transaction();
    before_only["commitBeforeMs"] = json!(5_000_u64);
    assert!(decode::operation("state.transaction", before_only).is_ok());

    for invalid in [
        json!({"schemaVersion":0,"checks":[],"writes":[],"commitNotBeforeMs":5000,"commitBeforeMs":5000}),
        json!({"schemaVersion":0,"checks":[],"writes":[],"commitNotBeforeMs":6000,"commitBeforeMs":5000}),
        json!({"schemaVersion":0,"checks":[],"writes":[],"commitBeforeMs":"5000"}),
        json!({"schemaVersion":0,"checks":[],"writes":[],"commitNotBeforeMs":9_007_199_254_740_992_u64}),
        json!({"schemaVersion":0,"checks":[],"writes":[],"commitBeforeMs":9_007_199_254_740_992_u64}),
    ] {
        assert_eq!(
            rejection("state.transaction", invalid).code,
            "INVALID_ARGUMENT"
        );
    }

    let expired = errors::state(crate::durable_state::app_state::AppStateError::State(
        chariox_app_runtime::managed_state::StateError::CommitWindowExpired,
    ));
    assert_eq!(expired.code, "COMMIT_WINDOW_EXPIRED");
    assert_eq!(expired.retryable, Some(false));
}
