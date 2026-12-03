use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Result, ScheduledEventError};

pub const DEFAULT_MAX_FILTER_DEPTH: usize = 8;
pub const DEFAULT_MAX_FILTER_CLAUSES: usize = 64;
const MAX_FIELD_SEGMENTS: usize = 16;
const MAX_SEGMENT_LEN: usize = 64;
const MAX_PATTERN_LEN: usize = 256;
const MAX_IN_VALUES: usize = 64;
const MAX_GLOB_STARS: usize = 8;

/// Structured, deterministic event filter AST (zero arbitrary code execution, zero regex).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EventFilterExpr {
    All { clauses: Vec<EventFilterExpr> },
    Any { clauses: Vec<EventFilterExpr> },
    Not { clause: Box<EventFilterExpr> },
    Eq { field: String, value: Value },
    Prefix { field: String, prefix: String },
    Glob { field: String, pattern: String },
    In { field: String, values: Vec<Value> },
    Exists { field: String },
}

/// Validates filter AST depth, total clause budget, dotted field paths, and scalar bounds.
pub fn validate_filter(expr: &EventFilterExpr, max_depth: usize, max_clauses: usize) -> Result<()> {
    let mut clauses = 0usize;
    validate_node(expr, 1, max_depth, max_clauses, &mut clauses)
}

fn validate_node(
    expr: &EventFilterExpr,
    depth: usize,
    max_depth: usize,
    max_clauses: usize,
    clauses: &mut usize,
) -> Result<()> {
    if depth > max_depth {
        return Err(ScheduledEventError::FilterTooDeep { max: max_depth });
    }
    *clauses += 1;
    if *clauses > max_clauses {
        return Err(ScheduledEventError::FilterTooComplex { max: max_clauses });
    }
    match expr {
        EventFilterExpr::All { clauses: children } | EventFilterExpr::Any { clauses: children } => {
            if children.len() > max_clauses {
                return Err(ScheduledEventError::FilterTooComplex { max: max_clauses });
            }
            for child in children {
                validate_node(child, depth + 1, max_depth, max_clauses, clauses)?;
            }
        }
        EventFilterExpr::Not { clause } => {
            validate_node(clause, depth + 1, max_depth, max_clauses, clauses)?;
        }
        EventFilterExpr::Eq { field, value } => {
            validate_field_path(field)?;
            validate_scalar(value)?;
        }
        EventFilterExpr::Prefix { field, prefix } => {
            validate_field_path(field)?;
            if prefix.len() > MAX_PATTERN_LEN || prefix.bytes().any(|b| b == 0) {
                return Err(ScheduledEventError::InvalidFilter(
                    "prefix exceeds length bound or contains NUL".to_string(),
                ));
            }
        }
        EventFilterExpr::Glob { field, pattern } => {
            validate_field_path(field)?;
            if pattern.is_empty()
                || pattern.len() > MAX_PATTERN_LEN
                || pattern.bytes().any(|b| b == 0)
            {
                return Err(ScheduledEventError::InvalidFilter(
                    "glob pattern must be 1..=256 bytes without NUL".to_string(),
                ));
            }
            let stars = pattern.bytes().filter(|&b| b == b'*').count();
            if stars > MAX_GLOB_STARS {
                return Err(ScheduledEventError::InvalidFilter(format!(
                    "glob pattern exceeds maximum of {MAX_GLOB_STARS} '*' wildcards"
                )));
            }
        }
        EventFilterExpr::In { field, values } => {
            validate_field_path(field)?;
            if values.is_empty() || values.len() > MAX_IN_VALUES {
                return Err(ScheduledEventError::InvalidFilter(format!(
                    "in set must have 1..={MAX_IN_VALUES} scalar values"
                )));
            }
            for v in values {
                validate_scalar(v)?;
            }
        }
        EventFilterExpr::Exists { field } => {
            validate_field_path(field)?;
        }
    }
    Ok(())
}

fn validate_field_path(path: &str) -> Result<()> {
    if path.is_empty() || path.bytes().any(|b| b == 0) {
        return Err(ScheduledEventError::InvalidFilter(
            "filter field path must be non-empty without NUL".to_string(),
        ));
    }
    let segments: Vec<&str> = path.split('.').collect();
    if segments.len() > MAX_FIELD_SEGMENTS {
        return Err(ScheduledEventError::InvalidFilter(format!(
            "filter field path exceeds {MAX_FIELD_SEGMENTS} segments"
        )));
    }
    for seg in segments {
        if seg.is_empty()
            || seg.len() > MAX_SEGMENT_LEN
            || !seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(ScheduledEventError::InvalidFilter(format!(
                "invalid filter field path segment: '{seg}'"
            )));
        }
    }
    Ok(())
}

fn validate_scalar(value: &Value) -> Result<()> {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
        Value::String(s) if s.len() <= MAX_PATTERN_LEN && !s.bytes().any(|b| b == 0) => Ok(()),
        Value::String(_) => Err(ScheduledEventError::InvalidFilter(
            "filter scalar string exceeds length bound or contains NUL".to_string(),
        )),
        Value::Array(_) | Value::Object(_) => Err(ScheduledEventError::InvalidFilter(
            "filter comparison values must be JSON scalars".to_string(),
        )),
    }
}

impl EventFilterExpr {
    /// Evaluates this filter deterministically against an event JSON payload.
    pub fn matches(&self, payload: &Value) -> bool {
        match self {
            Self::All { clauses } => clauses.iter().all(|c| c.matches(payload)),
            Self::Any { clauses } => clauses.iter().any(|c| c.matches(payload)),
            Self::Not { clause } => !clause.matches(payload),
            Self::Eq { field, value } => lookup_path(payload, field)
                .map(|actual| json_scalar_eq(actual, value))
                .unwrap_or(false),
            Self::Prefix { field, prefix } => lookup_path(payload, field)
                .and_then(Value::as_str)
                .map(|s| s.starts_with(prefix.as_str()))
                .unwrap_or(false),
            Self::Glob { field, pattern } => lookup_path(payload, field)
                .and_then(Value::as_str)
                .map(|s| glob_match(pattern, s))
                .unwrap_or(false),
            Self::In { field, values } => lookup_path(payload, field)
                .map(|actual| {
                    values
                        .iter()
                        .any(|candidate| json_scalar_eq(actual, candidate))
                })
                .unwrap_or(false),
            Self::Exists { field } => lookup_path(payload, field)
                .map(|actual| !actual.is_null())
                .unwrap_or(false),
        }
    }
}

fn lookup_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = root;
    for segment in path.split('.') {
        current = current.as_object()?.get(segment)?;
    }
    Some(current)
}

fn json_scalar_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => json_number_eq(x, y),
        _ => false,
    }
}

/// Exact JSON number equality that never aliases large `i64`/`u64` integers through `f64` rounding.
fn json_number_eq(x: &serde_json::Number, y: &serde_json::Number) -> bool {
    match (number_as_exact_i128(x), number_as_exact_i128(y)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => match (x.as_f64(), y.as_f64()) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        },
        _ => false,
    }
}

/// Converts a JSON number to its exact `i128` mathematical value if and only if it is an exact
/// integer within `[-2^127, 2^127)`. Finite integral `f64` values convert exactly to `i128`
/// without ever casting `i64`/`u64` values to `f64`.
fn number_as_exact_i128(n: &serde_json::Number) -> Option<i128> {
    if let Some(i) = n.as_i64() {
        return Some(i128::from(i));
    }
    if let Some(u) = n.as_u64() {
        return Some(i128::from(u));
    }
    let f = n.as_f64()?;
    if !f.is_finite() || f.fract() != 0.0 {
        return None;
    }
    const TWO_POW_127: f64 = 170_141_183_460_469_231_731_687_303_715_884_105_728.0;
    if !(-TWO_POW_127..TWO_POW_127).contains(&f) {
        return None;
    }
    let as_int = f as i128;
    if (as_int as f64) == f {
        Some(as_int)
    } else {
        None
    }
}

/// Deterministic linear-time two-pointer glob matcher supporting `*` and `?` (zero ReDoS).
/// Wildcard `*` is checked BEFORE literal equality so patterns like `*a` match `*ba`.
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}
