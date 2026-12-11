//! MP-08 / MP-10 / MP-11: provider-reported token accounting primitives.
//!
//! Provider/runtime/history share these counters at local448 / peer91. No
//! credential access. Inputs are
//! official harness counters, never estimates from text length. Input includes
//! cache; output includes reasoning. None means unreported, not zero.

pub(crate) mod record;
pub mod report;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    #[serde(rename = "input_tokens")]
    pub input: Option<u64>,
    #[serde(rename = "cached_input_tokens")]
    pub cached_input: Option<u64>,
    pub cache_write: Option<u64>,
    pub cache_write_5m: Option<u64>,
    pub cache_write_1h: Option<u64>,
    #[serde(rename = "output_tokens")]
    pub output: Option<u64>,
    #[serde(rename = "reasoning_tokens")]
    pub reasoning: Option<u64>,
}

/// Parse one Codex cumulative usage breakdown. The runtime must difference
/// thread totals against the previous turn, not sum repeated update events or
/// use `last` (which represents the most recent model request/context).
pub fn codex_usage(value: &Value) -> Option<Usage> {
    let input = value.get("inputTokens")?.as_u64()?;
    let output = value.get("outputTokens")?.as_u64()?;
    let cached_input = counter(value, "cachedInputTokens")?;
    let reasoning = counter(value, "reasoningOutputTokens")?;
    if cached_input.is_some_and(|n| n > input) || reasoning.is_some_and(|n| n > output) {
        return None;
    }
    Some(Usage {
        input: Some(input),
        cached_input,
        output: Some(output),
        reasoning,
        ..Usage::default()
    })
}

/// Claude result usage excludes cached reads/writes from `input_tokens`.
/// Result counters aggregate a CLI turn; do not also add streamed message usage.
pub fn claude_usage(value: &Value) -> Option<Usage> {
    let base = value.get("input_tokens")?.as_u64()?;
    let output = value.get("output_tokens")?.as_u64()?;
    let cached = counter(value, "cache_read_input_tokens")?;
    let write = counter(value, "cache_creation_input_tokens")?;
    let input = match (cached, write) {
        (Some(cached), Some(write)) => Some(base.checked_add(cached)?.checked_add(write)?),
        _ => None,
    };
    let creation = value.get("cache_creation").unwrap_or(&Value::Null);
    let five = counter(creation, "ephemeral_5m_input_tokens")?;
    let hour = counter(creation, "ephemeral_1h_input_tokens")?;
    if let (Some(write), Some(five), Some(hour)) = (write, five, hour) {
        if five.checked_add(hour)? != write {
            return None;
        }
    }
    Some(Usage {
        input,
        cached_input: cached,
        cache_write: write,
        cache_write_5m: five,
        cache_write_1h: hour,
        output: Some(output),
        reasoning: None,
    })
}

/// OpenCode assistant message counters exclude cache and reasoning from their
/// input/output fields. Deduplicate by message ID before aggregating a turn.
pub fn opencode_usage(value: &Value) -> Option<Usage> {
    let base = value.get("input")?.as_u64()?;
    let visible_output = value.get("output")?.as_u64()?;
    let reasoning = counter(value, "reasoning")?;
    let cache = value.get("cache").unwrap_or(&Value::Null);
    let cached = counter(cache, "read")?;
    let write = counter(cache, "write")?;
    let input = match (cached, write) {
        (Some(cached), Some(write)) => Some(base.checked_add(cached)?.checked_add(write)?),
        _ => None,
    };
    Some(Usage {
        input,
        cached_input: cached,
        cache_write: write,
        output: match reasoning {
            Some(n) => Some(visible_output.checked_add(n)?),
            None => None,
        },
        reasoning,
        ..Usage::default()
    })
}

/// Antigravity ACP `session/prompt` result usage reports per-turn counters where
/// `inputTokens` excludes cached reads/writes (`cachedReadTokens`,
/// `cachedWriteTokens`) while `outputTokens` already includes `thoughtTokens`.
pub fn antigravity_usage(value: &Value) -> Option<Usage> {
    let base = value
        .get("inputTokens")
        .or_else(|| value.get("input_tokens"))?
        .as_u64()?;
    let output = value
        .get("outputTokens")
        .or_else(|| value.get("output_tokens"))?
        .as_u64()?;
    let cached = counter_any(value, &["cachedReadTokens", "cached_read_tokens"])?;
    let write = counter_any(value, &["cachedWriteTokens", "cached_write_tokens"])?;
    let reasoning = counter_any(value, &["thoughtTokens", "thought_tokens"])?;
    if reasoning.is_some_and(|n| n > output) {
        return None;
    }
    let total = counter_any(value, &["totalTokens", "total_tokens"])?;
    let input = match (cached, write) {
        (Some(cached), Some(write)) => Some(base.checked_add(cached)?.checked_add(write)?),
        (None, None) if total.is_none() || total == base.checked_add(output) => Some(base),
        _ => None,
    };
    Some(Usage {
        input,
        cached_input: cached,
        cache_write: write,
        output: Some(output),
        reasoning,
        ..Usage::default()
    })
}

impl Usage {
    pub fn zero() -> Self {
        Self {
            input: Some(0),
            cached_input: Some(0),
            cache_write: Some(0),
            cache_write_5m: Some(0),
            cache_write_1h: Some(0),
            output: Some(0),
            reasoning: Some(0),
        }
    }
    pub fn difference(self, baseline: Self) -> Option<Self> {
        fn diff(a: Option<u64>, b: Option<u64>) -> Option<Option<u64>> {
            match (a, b) {
                (Some(a), Some(b)) => a.checked_sub(b).map(Some),
                _ => Some(None),
            }
        }
        Some(Self {
            input: diff(self.input, baseline.input)?,
            cached_input: diff(self.cached_input, baseline.cached_input)?,
            cache_write: diff(self.cache_write, baseline.cache_write)?,
            cache_write_5m: diff(self.cache_write_5m, baseline.cache_write_5m)?,
            cache_write_1h: diff(self.cache_write_1h, baseline.cache_write_1h)?,
            output: diff(self.output, baseline.output)?,
            reasoning: diff(self.reasoning, baseline.reasoning)?,
        })
    }
}

fn counter(value: &Value, key: &str) -> Option<Option<u64>> {
    match value.get(key) {
        None => Some(None),
        Some(value) => value.as_u64().map(Some),
    }
}

fn counter_any(value: &Value, keys: &[&str]) -> Option<Option<u64>> {
    for key in keys {
        if let Some(found) = value.get(*key) {
            return found.as_u64().map(Some);
        }
    }
    Some(None)
}

#[cfg(test)]
#[path = "usage_accounting/tests.rs"]
mod tests;
