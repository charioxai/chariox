use super::*;
use serde_json::json;

#[test]
fn codex_uses_cumulative_components_without_counting_reasoning_twice() {
    let usage = codex_usage(&json!({"inputTokens":1000,"cachedInputTokens":800,
        "outputTokens":100,"reasoningOutputTokens":60}))
    .unwrap();
    assert_eq!(usage.input, Some(1000));
    assert_eq!(usage.reasoning, Some(60));
    assert_eq!(usage.output, Some(100));
}

#[test]
fn missing_and_invalid_components_are_not_free_usage() {
    assert!(codex_usage(&json!({"totalTokens":10})).is_none());
    assert!(codex_usage(&json!({"inputTokens":-1,"outputTokens":2})).is_none());
    assert!(
        codex_usage(&json!({"inputTokens":1,"cachedInputTokens":2,"outputTokens":0})).is_none()
    );
    let unknown_cache = codex_usage(&json!({"inputTokens":10,"outputTokens":2})).unwrap();
    assert_eq!(unknown_cache.cached_input, None);
    let zero =
        codex_usage(&json!({"inputTokens":0,"cachedInputTokens":0,"outputTokens":0})).unwrap();
    assert_eq!(zero.input, Some(0));
    assert_eq!(zero.cached_input, Some(0));
    assert_eq!(zero.output, Some(0));
    assert_ne!(unknown_cache.cached_input, zero.cached_input);
}

#[test]
fn claude_cache_writes_preserve_reported_ttl_and_reads_are_separate() {
    let value = json!({"input_tokens":10,"output_tokens":2,
        "cache_read_input_tokens":100,"cache_creation_input_tokens":20,
        "cache_creation":{"ephemeral_5m_input_tokens":15,"ephemeral_1h_input_tokens":5}});
    let usage = claude_usage(&value).unwrap();
    assert_eq!(usage.input, Some(130));
    assert_eq!(usage.cache_write_5m, Some(15));
    assert_eq!(usage.cache_write_1h, Some(5));
    let mut no_ttl = value.clone();
    no_ttl.as_object_mut().unwrap().remove("cache_creation");
    let unreported = claude_usage(&no_ttl).unwrap();
    assert_eq!(unreported.cache_write, Some(20));
    assert_eq!(unreported.cache_write_5m, None);
    assert_eq!(unreported.cache_write_1h, None);
}

#[test]
fn opencode_output_excludes_reasoning_so_normalization_includes_it_once() {
    let usage = opencode_usage(&json!({"input":10,"output":2,"reasoning":3,
        "cache":{"read":100,"write":0}}))
    .unwrap();
    assert_eq!(usage.input, Some(110));
    assert_eq!(usage.output, Some(5));
}

#[test]
fn overflow_is_rejected_and_large_counters_do_not_wrap() {
    assert!(
        opencode_usage(&json!({"input":u64::MAX,"output":1,"reasoning":1,
        "cache":{"read":1,"write":0}}))
        .is_none()
    );
    let usage =
        codex_usage(&json!({"inputTokens":u64::MAX,"cachedInputTokens":0,"outputTokens":0}))
            .unwrap();
    assert_eq!(usage.input, Some(u64::MAX));
    assert_eq!(
        usage.difference(Usage::zero()).unwrap().input,
        Some(u64::MAX)
    );
}

#[test]
fn missing_cumulative_baseline_never_invents_a_zero_counter() {
    assert_eq!(
        Usage::zero().difference(Usage::default()).unwrap(),
        Usage::default()
    );
    assert_eq!(
        Usage::zero().difference(Usage::zero()).unwrap(),
        Usage::zero()
    );
}

#[test]
fn antigravity_usage_includes_cache_in_input_and_does_not_double_count_thought_tokens() {
    let turn2 = antigravity_usage(&json!({
        "inputTokens": 2169,
        "outputTokens": 16,
        "cachedReadTokens": 7260,
        "cachedWriteTokens": 0,
        "thoughtTokens": 12,
        "totalTokens": 9445
    }))
    .unwrap();
    assert_eq!(turn2.input, Some(9429));
    assert_eq!(turn2.cached_input, Some(7260));
    assert_eq!(turn2.cache_write, Some(0));
    assert_eq!(turn2.output, Some(16));
    assert_eq!(turn2.reasoning, Some(12));

    // Reject impossible reasoning > output and overflow.
    assert!(antigravity_usage(&json!({
        "inputTokens": 100,
        "outputTokens": 10,
        "thoughtTokens": 11
    }))
    .is_none());
    assert!(antigravity_usage(&json!({
        "inputTokens": u64::MAX,
        "outputTokens": 1,
        "cachedReadTokens": 1,
        "cachedWriteTokens": 0
    }))
    .is_none());

    // Unreported optional fields stay None rather than fabricating zero.
    let minimal = antigravity_usage(&json!({
        "inputTokens": 120,
        "outputTokens": 30,
        "totalTokens": 150
    }))
    .unwrap();
    assert_eq!(minimal.input, Some(120));
    assert_eq!(minimal.cached_input, None);
    assert_eq!(minimal.cache_write, None);
    assert_eq!(minimal.reasoning, None);
}
