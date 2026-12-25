//! Which surface an agent's call goes to (Q7): a named target, else the turn's origin client, else the only
//! open client. A client is one authenticated identity; its tabs are its surfaces, and its most recently
//! focused one takes the call. Nothing is queued for a client that is not open. A turn sees only the clients of
//! the person it acts for: names, the only-open fallback and the lists in refusals count no one else's.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Value};

use super::{refusal, RefusedSurface, Surface, UiClient, UiSurfaceError, UiSurfaces};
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
    pub(crate) fn named(&self) -> bool {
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

    /// Whether a tab is one the target names: its name and its kind, where given.
    fn names_tab(&self, surface: &Surface) -> bool {
        self.name
            .as_ref()
            .is_none_or(|name| surface.name.trim().eq_ignore_ascii_case(name.trim()))
            && self.kind.is_none_or(|kind| kind == surface.kind)
    }

    fn matches(&self, client: &OpenClient<'_>) -> bool {
        self.client
            .as_ref()
            .is_none_or(|wanted| wanted == client.id)
            && client
                .surfaces
                .iter()
                .any(|surface| self.names_tab(surface))
    }

    fn matches_refused(&self, client: &UiClient, refused: &RefusedSurface) -> bool {
        self.client
            .as_ref()
            .is_none_or(|wanted| wanted == &client.id)
            && self.name.as_ref().is_none_or(|wanted| {
                refused
                    .name
                    .as_deref()
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case(wanted.trim()))
            })
            && self.kind.is_none_or(|wanted| refused.kind == Some(wanted))
    }
}

fn outdated_refusal(client: &UiClient, refused: &RefusedSurface) -> UiSurfaceError {
    let label = match (&refused.name, refused.kind) {
        (Some(name), Some(kind)) => format!("{name:?} ({}, client {})", kind.word(), client.id),
        (Some(name), None) => format!("{name:?} (client {})", client.id),
        _ => format!("the open screen (client {})", client.id),
    };
    refusal(
        "UI_CLIENT_OUTDATED",
        format!(
            "{label} is open on an older web version whose UI actions do not match this machine ({}); it reloads to the newer version on its own once idle, or the person can reload the page",
            refused.reason,
        ),
    )
}

/// Whose screens a turn sees and drives: the client its prompt came from, and the person it acts for (that
/// client's person, or with no origin the Room's owner). `person` says whether a client's person is that person.
pub(crate) struct UiAudience<'a> {
    pub(crate) origin: Option<&'a UiClient>,
    pub(crate) person: &'a (dyn Fn(&str) -> bool + Sync),
}

impl UiAudience<'_> {
    fn origin_id(&self) -> Option<&str> {
        self.origin.map(|origin| origin.id.as_str())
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
        format!(
            "{:?} ({}, client {})",
            self.front.name,
            self.front.kind.word(),
            self.id
        )
    }
}

/// The open clients of the audience's person.
fn open_clients<'a>(
    surfaces: impl Iterator<Item = &'a Surface>,
    audience: &UiAudience<'_>,
) -> Vec<OpenClient<'a>> {
    let mut by_client: BTreeMap<&str, Vec<&Surface>> = BTreeMap::new();
    for surface in surfaces.filter(|surface| (audience.person)(&surface.client.person)) {
        by_client
            .entry(&surface.client.id)
            .or_default()
            .push(surface);
    }
    by_client
        .into_iter()
        .filter_map(|(id, surfaces)| {
            let front = *surfaces
                .iter()
                .max_by_key(|surface| surface.focused_at_ms)?;
            Some(OpenClient {
                id,
                front,
                surfaces,
            })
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
    /// `chariox.ui_clients`: every open client of the audience's person, plus the origin client when it is not open.
    pub(crate) fn clients(&self, audience: &UiAudience<'_>) -> Value {
        let origin = audience.origin_id();
        let registry = self.lock();
        let clients = open_clients(registry.live(), audience);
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
        let mut listed_ids: std::collections::BTreeSet<&str> =
            clients.iter().map(|client| client.id).collect();
        for (client, refused) in registry
            .refused_streams()
            .filter(|(client, _)| (audience.person)(&client.person))
        {
            if listed_ids.insert(client.id.as_str()) {
                rows.push(json!({
                    "client": client.id,
                    "name": refused.name,
                    "kind": refused.kind,
                    "origin": origin == Some(client.id.as_str()),
                    "live": false,
                    "focused": false,
                    "outdated": true,
                    "reason": format!(
                        "open on an older web version whose UI actions do not match this machine ({}); waiting to reload",
                        refused.reason,
                    ),
                }));
            }
        }
        if let Some(origin) = origin.filter(|origin| !listed_ids.contains(*origin)) {
            rows.push(json!({"client": origin, "name": null, "kind": null, "origin": true, "live": false, "focused": false}));
        }
        Value::Array(rows)
    }

    /// The surface a call goes to, or why none.
    pub(crate) fn resolve(
        &self,
        target: &UiTarget,
        audience: &UiAudience<'_>,
    ) -> Result<String, UiSurfaceError> {
        let origin = audience.origin_id();
        let registry = self.lock();
        let clients = open_clients(registry.live(), audience);
        let refused_clients: Vec<(&UiClient, &RefusedSurface)> = registry
            .refused_streams()
            .filter(|(client, _)| (audience.person)(&client.person))
            .collect();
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
            let matching: Vec<&OpenClient<'_>> = clients
                .iter()
                .filter(|client| target.matches(client))
                .collect();
            match matching.as_slice() {
                [] => {
                    if let Some((client, refused)) = refused_clients
                        .iter()
                        .find(|(client, refused)| target.matches_refused(client, refused))
                    {
                        return Err(outdated_refusal(client, refused));
                    }
                    return Err(not_open(target.describe()));
                }
                [one] => *one,
                _ => return Err(ambiguous(target.describe(), &matching)),
            }
        } else if let Some(origin) = origin {
            clients
                .iter()
                .find(|client| client.id == origin)
                .ok_or_else(|| {
                    if let Some((client, refused)) = refused_clients
                        .iter()
                        .find(|(client, _)| client.id == origin)
                    {
                        return outdated_refusal(client, refused);
                    }
                    not_open(format!(
                        "the screen this prompt came from (client {origin})"
                    ))
                })?
        } else {
            match all.as_slice() {
                [] => {
                    if let Some((client, refused)) = refused_clients.first() {
                        return Err(outdated_refusal(client, refused));
                    }
                    return Err(not_open("no screen of the person".into()));
                }
                [one] => *one,
                _ => {
                    return Err(ambiguous(
                        "this prompt has no sender screen and".into(),
                        &all,
                    ))
                }
            }
        };
        // The most recently focused of the client's tabs the target names (by name and kind); with neither, its
        // most recently focused tab.
        let surface = chosen
            .surfaces
            .iter()
            .filter(|surface| target.names_tab(surface))
            .max_by_key(|surface| surface.focused_at_ms)
            .copied()
            .unwrap_or(chosen.front);
        Ok(surface.id.clone())
    }
}
