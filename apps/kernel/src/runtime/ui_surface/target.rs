//! Which surface an agent's call goes to (Q7): a named target, else the turn's origin client, else the only
//! open client. A client is one authenticated identity; its tabs are its surfaces, and its most recently
//! focused one takes the call. Nothing is queued for a client that is not open.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Value};

use super::{refusal, Surface, UiSurfaceError, UiSurfaces};
use crate::local::UiSurfaceKind;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UiTarget {
    #[serde(default)]
    client: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<UiSurfaceKind>,
}

impl UiTarget {
    fn named(&self) -> bool {
        self.client.is_some() || self.name.is_some() || self.kind.is_some()
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(name) = &self.name {
            parts.push(format!("named {name:?}"));
        }
        if let Some(kind) = self.kind {
            parts.push(format!("of kind {}", kind.word()));
        }
        if let Some(client) = &self.client {
            parts.push(format!("client {client}"));
        }
        format!("the screen {}", parts.join(", "))
    }

    fn matches(&self, client: &OpenClient<'_>) -> bool {
        self.client.as_ref().is_none_or(|wanted| wanted == client.id)
            && self.kind.is_none_or(|kind| kind == client.front.kind)
            && self.name.as_ref().is_none_or(|name| {
                client
                    .surfaces
                    .iter()
                    .any(|surface| surface.name.trim().eq_ignore_ascii_case(name.trim()))
            })
    }
}

/// One open client: its surfaces, and the most recently focused one.
struct OpenClient<'a> {
    id: &'a str,
    front: &'a Surface,
    surfaces: Vec<&'a Surface>,
}

impl OpenClient<'_> {
    fn label(&self) -> String {
        format!("{:?} ({}, client {})", self.front.name, self.front.kind.word(), self.id)
    }
}

fn open_clients<'a>(surfaces: impl Iterator<Item = &'a Surface>) -> Vec<OpenClient<'a>> {
    let mut by_client: BTreeMap<&str, Vec<&Surface>> = BTreeMap::new();
    for surface in surfaces {
        by_client.entry(&surface.client).or_default().push(surface);
    }
    by_client
        .into_iter()
        .filter_map(|(id, surfaces)| {
            let front = *surfaces.iter().max_by_key(|surface| surface.focused_at_ms)?;
            Some(OpenClient { id, front, surfaces })
        })
        .collect()
}

fn listed(clients: &[&OpenClient<'_>]) -> String {
    if clients.is_empty() {
        return "none".into();
    }
    clients
        .iter()
        .map(|client| client.label())
        .collect::<Vec<_>>()
        .join(", ")
}

impl UiSurfaces {
    /// `chariox.ui_clients`: every open client, plus the origin client when it is not open.
    pub(crate) fn clients(&self, origin: Option<&str>) -> Value {
        let registry = self.lock();
        let clients = open_clients(registry.live());
        let focused = clients
            .iter()
            .max_by_key(|client| client.front.focused_at_ms)
            .map(|client| client.id);
        let mut rows: Vec<Value> = clients
            .iter()
            .map(|client| {
                json!({
                    "client": client.id,
                    "name": client.front.name,
                    "kind": client.front.kind,
                    "origin": origin == Some(client.id),
                    "live": true,
                    "focused": focused == Some(client.id),
                    "tabs": client.surfaces.len(),
                })
            })
            .collect();
        if let Some(origin) = origin.filter(|origin| clients.iter().all(|c| c.id != *origin)) {
            rows.push(json!({"client": origin, "name": null, "kind": null, "origin": true, "live": false, "focused": false}));
        }
        Value::Array(rows)
    }

    /// The surface a call goes to, or why none.
    pub(crate) fn resolve(
        &self,
        target: &UiTarget,
        origin: Option<&str>,
    ) -> Result<String, UiSurfaceError> {
        let registry = self.lock();
        let clients = open_clients(registry.live());
        let all: Vec<&OpenClient<'_>> = clients.iter().collect();
        let not_open = |what: String| {
            refusal(
                "UI_CLIENT_NOT_OPEN",
                format!(
                    "{what} is not open; nothing was queued. Open screens: {}",
                    listed(&all)
                ),
            )
        };
        let ambiguous = |what: String, matching: &[&OpenClient<'_>]| {
            refusal(
                "AMBIGUOUS_CLIENT",
                format!(
                    "{what} matches several open screens: {}. Ask the person which one, then name it with target.client or target.name",
                    listed(matching)
                ),
            )
        };
        let chosen = if target.named() {
            let matching: Vec<&OpenClient<'_>> =
                clients.iter().filter(|client| target.matches(client)).collect();
            match matching.as_slice() {
                [] => return Err(not_open(target.describe())),
                [one] => *one,
                _ => return Err(ambiguous(target.describe(), &matching)),
            }
        } else if let Some(origin) = origin {
            clients
                .iter()
                .find(|client| client.id == origin)
                .ok_or_else(|| not_open(format!("the screen this prompt came from (client {origin})")))?
        } else {
            match all.as_slice() {
                [] => return Err(not_open("no screen of the person".into())),
                [one] => *one,
                _ => {
                    return Err(ambiguous(
                        "this prompt has no sender screen and".into(),
                        &all,
                    ))
                }
            }
        };
        // A name picks that tab among the client's tabs; otherwise its most recently focused tab.
        let surface = target
            .name
            .as_ref()
            .and_then(|name| {
                chosen
                    .surfaces
                    .iter()
                    .filter(|surface| surface.name.trim().eq_ignore_ascii_case(name.trim()))
                    .max_by_key(|surface| surface.focused_at_ms)
            })
            .copied()
            .unwrap_or(chosen.front);
        Ok(surface.id.clone())
    }
}
