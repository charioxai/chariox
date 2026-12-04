use super::canonical::canonical_json;
use super::paths::{Op, Target};
use super::stamp::Stamp;
use serde_json::Value;
use std::collections::BTreeSet;

/// One write to the person document. Built only by [`Entry::parse`], so a
/// held entry always has a path some rule accepts.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub(crate) path: String,
    pub(crate) target: Target,
    pub(crate) change: Change,
    pub(crate) stamp: Stamp,
    /// "you" or the name of the agent that wrote it.
    pub(crate) by: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Change {
    /// `Value::Null` clears the value.
    Set(Value),
    Add,
    /// The add stamps this delete saw: its tombstone.
    Remove(BTreeSet<Stamp>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalCode {
    Shape,
    Stamp,
    By,
    Path,
    Seen,
    Value,
}

impl RefusalCode {
    pub fn as_str(self) -> &'static str {
        match self {
            RefusalCode::Shape => "shape",
            RefusalCode::Stamp => "stamp",
            RefusalCode::By => "by",
            RefusalCode::Path => "path",
            RefusalCode::Seen => "seen",
            RefusalCode::Value => "value",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: RefusalCode,
    pub reason: String,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "person document entry refused ({}): {}",
            self.code.as_str(),
            self.reason
        )
    }
}

impl std::error::Error for Refusal {}

fn refuse(code: RefusalCode, reason: impl Into<String>) -> Refusal {
    Refusal {
        code,
        reason: reason.into(),
    }
}

impl Entry {
    pub fn parse(input: &Value) -> Result<Entry, Refusal> {
        let object = input
            .as_object()
            .ok_or_else(|| refuse(RefusalCode::Shape, "an entry is a JSON object"))?;
        let (op, fields): (Op, &[&str]) = match object.get("op").and_then(Value::as_str) {
            Some("set") => (Op::Set, &["by", "op", "path", "stamp", "value"]),
            Some("add") => (Op::Add, &["by", "op", "path", "stamp"]),
            Some("remove") => (Op::Remove, &["by", "op", "path", "seen", "stamp"]),
            _ => {
                return Err(refuse(
                    RefusalCode::Shape,
                    r#"op must be "set", "add" or "remove""#,
                ))
            }
        };
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        keys.sort_unstable();
        if keys != fields {
            return Err(refuse(
                RefusalCode::Shape,
                format!("this entry has exactly the fields {}", fields.join(", ")),
            ));
        }
        let field = |key: &str| object.get(key).unwrap_or(&Value::Null);
        let stamp = Stamp::parse(field("stamp")).ok_or_else(|| {
            refuse(
                RefusalCode::Stamp,
                "stamp is {ms, n} as non-negative integers and r as 16 lowercase hex digits",
            )
        })?;
        let by = field("by")
            .as_str()
            .filter(|by| !by.is_empty())
            .ok_or_else(|| refuse(RefusalCode::By, r#"by is "you" or an agent name"#))?;
        let path = field("path")
            .as_str()
            .ok_or_else(|| refuse(RefusalCode::Path, "path is a dot-separated string"))?;
        let target = Target::of(path, op).ok_or_else(|| {
            refuse(
                RefusalCode::Path,
                format!("no person document rule accepts this op on \"{path}\""),
            )
        })?;
        let change = match op {
            Op::Add => Change::Add,
            Op::Remove => Change::Remove(
                field("seen")
                    .as_array()
                    .and_then(|seen| seen.iter().map(Stamp::parse).collect())
                    .ok_or_else(|| {
                        refuse(
                            RefusalCode::Seen,
                            "seen lists the add stamps the delete saw",
                        )
                    })?,
            ),
            Op::Set => {
                let value = field("value");
                if !target.fits(value) {
                    return Err(refuse(
                        RefusalCode::Value,
                        format!("\"{path}\" does not take this value"),
                    ));
                }
                Change::Set(value.clone())
            }
        };
        Ok(Entry {
            path: path.to_owned(),
            target,
            change,
            stamp,
            by: by.to_owned(),
        })
    }

    pub fn stamp(&self) -> &Stamp {
        &self.stamp
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// "you" or the name of the agent that wrote it.
    pub fn by(&self) -> &str {
        &self.by
    }

    pub fn op(&self) -> &'static str {
        match self.change {
            Change::Set(_) => "set",
            Change::Add => "add",
            Change::Remove(_) => "remove",
        }
    }

    /// The value a set wrote (`Value::Null` clears); `None` for an add or a remove.
    pub fn written(&self) -> Option<&Value> {
        match &self.change {
            Change::Set(value) => Some(value),
            Change::Add | Change::Remove(_) => None,
        }
    }

    /// The entry as a client sends it, in its canonical form.
    pub fn to_json(&self) -> Value {
        serde_json::from_str(&self.canonical_json()).expect("canonical JSON is JSON")
    }

    /// The bytes an entry hashes as: keys in code point order, and `seen`
    /// (a set) sorted.
    pub(crate) fn canonical_json(&self) -> String {
        let text = |value: &str| canonical_json(&Value::String(value.to_owned()));
        let (op, seen, value) = match &self.change {
            Change::Set(value) => (
                "set",
                String::new(),
                format!(r#","value":{}"#, canonical_json(value)),
            ),
            Change::Add => ("add", String::new(), String::new()),
            Change::Remove(seen) => {
                let seen: Vec<String> = seen.iter().map(Stamp::canonical_json).collect();
                (
                    "remove",
                    format!(r#""seen":[{}],"#, seen.join(",")),
                    String::new(),
                )
            }
        };
        format!(
            r#"{{"by":{},"op":"{op}","path":{},{seen}"stamp":{}{value}}}"#,
            text(&self.by),
            text(&self.path),
            self.stamp.canonical_json(),
        )
    }
}
