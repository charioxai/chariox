//! What each appearance tool writes to this kernel's copy of the person
//! document. Every write is a newest-wins value; the tools never add or remove
//! a theme or a dock app.
use super::registry::{registry, Base};
use super::token_value::fits;
use crate::person_doc::{self, Entry, ResolvedPersonDoc, Stamp};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// One write: a path of the document and its new value (`Value::Null` clears it).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Write {
    pub(crate) path: String,
    pub(crate) value: Value,
}

/// An agent's last change, which the kernel keeps per agent for `chariox.appearance_undo`.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct LastChange {
    pub(crate) writes: Vec<Replaced>,
}

/// A write that changed the copy: the value it wrote and the one it replaced (`Value::Null`: there was none).
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Replaced {
    pub(crate) path: String,
    pub(crate) wrote: Value,
    pub(crate) replaced: Value,
}

/// Fields of a device kind's layout section (panel width, dock hidden, grouping, ...); `null` clears one.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LayoutChange {
    #[serde(default)]
    pub(crate) desktop: Map<String, Value>,
    #[serde(default)]
    pub(crate) phone: Map<String, Value>,
}

/// This kernel's copy as the tools read it: its entries merged, the newest value at each path and the document.
pub(crate) struct HeldCopy {
    entries: Vec<Entry>,
    newest: BTreeMap<String, Value>,
    document: ResolvedPersonDoc,
}

impl HeldCopy {
    pub(crate) fn new(entries: &[Entry]) -> HeldCopy {
        let entries = person_doc::merge(entries, &[]);
        let mut newest = BTreeMap::new();
        for entry in &entries {
            if let Some(value) = entry.written() {
                newest.insert(entry.path().to_owned(), value.clone());
            }
        }
        let document = person_doc::resolve(&entries);
        HeldCopy {
            entries,
            newest,
            document,
        }
    }

    pub(crate) fn document(&self) -> &ResolvedPersonDoc {
        &self.document
    }

    /// In stamp order, oldest first.
    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    fn current(&self, path: &str) -> Value {
        self.newest.get(path).cloned().unwrap_or(Value::Null)
    }

    /// The theme the person sees: the document's choice, else the registry's default.
    pub(crate) fn active_theme(&self) -> &str {
        self.document
            .appearance
            .active
            .as_deref()
            .unwrap_or(&registry().default_theme)
    }

    fn base_of(&self, theme: &str) -> Option<Base> {
        match registry().built_in(theme) {
            Some(built_in) => Some(built_in.base),
            None => self
                .document
                .themes
                .get(theme)?
                .base
                .as_deref()
                .and_then(Base::of),
        }
    }

    /// The writes that change the copy, each with the value it replaces.
    pub(crate) fn changes(&self, writes: Vec<Write>) -> Vec<Replaced> {
        writes
            .into_iter()
            .filter_map(|write| {
                let current = self.current(&write.path);
                (current != write.value).then_some(Replaced {
                    path: write.path,
                    wrote: write.value,
                    replaced: current,
                })
            })
            .collect()
    }

    /// The entries of `changes`, written `by` an agent and stamped by this copy after every stamp it holds, so each
    /// wins over what the agent saw.
    pub(crate) fn entries_for(
        &self,
        changes: &[Replaced],
        replica: &str,
        now_ms: u64,
        by: &str,
    ) -> Result<Vec<Entry>, String> {
        let newest = self.entries.last().map(Entry::stamp);
        let mut clock = Stamp {
            ms: newest.map_or(0, |stamp| stamp.ms),
            n: newest.map_or(0, |stamp| stamp.n),
            r: replica.to_owned(),
        };
        let mut entries = Vec::with_capacity(changes.len());
        for change in changes {
            clock = person_doc::next(&clock, now_ms);
            let input = serde_json::json!({
                "by": by,
                "op": "set",
                "path": change.path,
                "stamp": {"ms": clock.ms, "n": clock.n, "r": clock.r},
                "value": change.wrote,
            });
            entries.push(Entry::parse(&input).map_err(|refusal| refusal.to_string())?);
        }
        Ok(entries)
    }
}

/// Token values checked as the theme-document check (Cloud's `theme-check.ts`) checks them: each names a registry
/// token as the shell does (`accent`, `pane-keyword`) and is a value of its type. `null` clears an override where
/// `clearing` allows it. Every problem is named, in that check's words.
pub(crate) fn check_tokens(
    tokens: &Map<String, Value>,
    clearing: bool,
) -> Result<Vec<(String, Value)>, Vec<String>> {
    let mut checked = Vec::new();
    let mut problems = Vec::new();
    for (name, value) in tokens {
        let Some(token) = registry().token(name) else {
            problems.push(format!("tokens: \"{name}\" is not a token."));
            continue;
        };
        match value {
            Value::Null if clearing => checked.push((name.clone(), Value::Null)),
            Value::String(text) if fits(token.kind, text) => {
                checked.push((name.clone(), value.clone()))
            }
            _ => problems.push(format!(
                "tokens: \"{name}\" must be {}; {value} is not.",
                token.kind.described()
            )),
        }
    }
    if problems.is_empty() {
        Ok(checked)
    } else {
        Err(problems)
    }
}

/// `chariox.appearance_set`: `theme` becomes the active theme; `tokens` override the theme active after the change;
/// `layout` sets fields of a device kind's section.
pub(crate) fn plan_set(
    copy: &HeldCopy,
    theme: Option<&str>,
    tokens: Option<&Map<String, Value>>,
    layout: Option<&LayoutChange>,
) -> Result<Vec<Write>, Vec<String>> {
    let mut writes = Vec::new();
    let mut problems = Vec::new();
    if let Some(theme) = theme {
        if registry().built_in(theme).is_some() || copy.document.themes.contains_key(theme) {
            writes.push(Write {
                path: "appearance.active".into(),
                value: theme.into(),
            });
        } else {
            let built_in: Vec<&str> = registry().themes.iter().map(|t| t.id.as_str()).collect();
            let own: Vec<&str> = copy.document.themes.keys().map(String::as_str).collect();
            problems.push(format!(
                "theme: \"{theme}\" is neither a built-in theme ({}) nor one of the person's own themes ({}).",
                built_in.join(", "),
                if own.is_empty() { "none".to_owned() } else { own.join(", ") }
            ));
        }
    }
    let target = theme.unwrap_or(copy.active_theme());
    if let Some(tokens) = tokens {
        match check_tokens(tokens, true) {
            Ok(checked) => writes.extend(checked.into_iter().map(|(name, value)| Write {
                path: format!("appearance.overrides.{target}.{name}"),
                value,
            })),
            Err(refused) => problems.extend(refused),
        }
    }
    if let Some(layout) = layout {
        for (device, fields) in [("desktop", &layout.desktop), ("phone", &layout.phone)] {
            for (field, value) in fields {
                let named = !field.is_empty()
                    && field
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
                if !named || field == "dock" {
                    problems.push(format!(
                        "layout.{device}: \"{field}\" is not a field this tool sets (letters, digits, _ and -; the dock's apps are not set here)."
                    ));
                    continue;
                }
                writes.push(Write {
                    path: format!("layout.{device}.{field}"),
                    value: value.clone(),
                });
            }
        }
    }
    if writes.is_empty() && problems.is_empty() {
        problems.push("give tokens, a theme or a layout change.".into());
    }
    if problems.is_empty() {
        Ok(writes)
    } else {
        Err(problems)
    }
}

/// Reset look (PLAN.md B.7): the built-in default for `base` becomes active (for the active theme's base when none
/// is given) and that theme's overrides are cleared. The person's own themes and their overrides are kept.
pub(crate) fn plan_reset(copy: &HeldCopy, base: Option<Base>) -> (Base, Vec<Write>) {
    let base = base
        .or_else(|| copy.base_of(copy.active_theme()))
        .unwrap_or(Base::Light);
    let theme = registry().reset_theme(base);
    let mut writes = vec![Write {
        path: "appearance.active".into(),
        value: theme.into(),
    }];
    if let Some(overrides) = copy.document.appearance.overrides.get(theme) {
        writes.extend(overrides.keys().map(|token| Write {
            path: format!("appearance.overrides.{theme}.{token}"),
            value: Value::Null,
        }));
    }
    (base, writes)
}

/// `chariox.appearance_undo`: each path of `last` back to the value it replaced, where it still holds the value
/// `last` wrote. A path changed since then (by the person, a device or another agent) keeps its newer value and is
/// returned in the second list.
pub(crate) fn plan_undo(copy: &HeldCopy, last: &LastChange) -> (Vec<Write>, Vec<String>) {
    let mut writes = Vec::new();
    let mut kept = Vec::new();
    for write in &last.writes {
        if copy.current(&write.path) == write.wrote {
            writes.push(Write {
                path: write.path.clone(),
                value: write.replaced.clone(),
            });
        } else {
            kept.push(write.path.clone());
        }
    }
    (writes, kept)
}
