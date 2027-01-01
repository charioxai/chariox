// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Which surface an agent's call goes to (Q7): a named target, else the turn's origin client, else the only
//! open client. A client is one authenticated identity; its tabs are its surfaces, and its most recently
//! focused one takes the call. Nothing is queued for a client that is not open. A turn sees only the clients of
//! the person it acts for: names, the only-open fallback and the lists in refusals count no one else's.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    refusal, RegistrationMismatch, Registry, Surface, UiClient, UiSurfaceError, UiSurfaces,
    VersionAdvice,
};
use crate::local::UiSurfaceKind;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiTarget {
    #[serde(default)]
    client: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<UiSurfaceKind>,
}

impl UiTarget {
    pub fn named(&self) -> bool {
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
}

/// Whose screens a turn sees and drives: the client its prompt came from, and the person it acts for (that
/// client's person, or with no origin the Room's owner). `person` says whether a client's person is that person.
pub struct UiAudience<'a> {
    pub origin: Option<&'a UiClient>,
    pub person: &'a (dyn Fn(&str) -> bool + Sync),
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

/// One open client whose `RegisterUiSurface` failed to decode or match the action catalogue and has no live surface.
struct MismatchedClient<'a> {
    id: &'a str,
    mismatch: &'a RegistrationMismatch,
    advice: VersionAdvice,
}

impl MismatchedClient<'_> {
    fn label(&self) -> String {
        match (&self.mismatch.name, self.mismatch.kind) {
            (Some(name), Some(kind)) => format!("{name:?} ({}, client {})", kind.word(), self.id),
            (Some(name), None) => format!("{name:?} (client {})", self.id),
            _ => format!("the open screen (client {})", self.id),
        }
    }

    fn matches_target(&self, target: &UiTarget) -> bool {
        target
            .client
            .as_ref()
            .is_none_or(|wanted| wanted == self.id)
            && target.name.as_ref().is_none_or(|name| {
                self.mismatch
                    .name
                    .as_deref()
                    .is_some_and(|got| got.trim().eq_ignore_ascii_case(name.trim()))
            })
            && target
                .kind
                .is_none_or(|kind| Some(kind) == self.mismatch.kind)
    }
}

fn mismatched_clients<'a>(
    registry: &'a Registry,
    live: &[OpenClient<'_>],
    audience: &UiAudience<'_>,
) -> Vec<MismatchedClient<'a>> {
    let mut by_client: BTreeMap<&str, MismatchedClient<'_>> = BTreeMap::new();
    for stream in registry.streams.values() {
        if stream.surface.is_some()
            || !(audience.person)(&stream.owner.person)
            || live.iter().any(|client| client.id == stream.owner.id)
        {
            continue;
        }
        if let Some(mismatch) = stream.mismatch.as_ref() {
            let id = stream.owner.id.as_str();
            let client = by_client.entry(id).or_insert(MismatchedClient {
                id,
                mismatch,
                advice: mismatch.advice,
            });
            if client.advice != mismatch.advice {
                client.advice = VersionAdvice::Unknown;
            }
        }
    }
    if let Some(origin) = audience.origin {
        if (audience.person)(&origin.person)
            && !by_client.contains_key(origin.id.as_str())
            && !live.iter().any(|client| client.id == origin.id)
        {
            if let Some((stored_client, remembered)) = registry
                .refused_clients
                .get_key_value(origin)
                .filter(|(_, remembered)| remembered.prompted_without_stream)
            {
                let id = stored_client.id.as_str();
                by_client.insert(
                    id,
                    MismatchedClient {
                        id,
                        mismatch: &remembered.mismatch,
                        advice: remembered.mismatch.advice,
                    },
                );
            }
        }
    }
    by_client.into_values().collect()
}

fn version_mismatch(
    what: String,
    mismatched: &[&MismatchedClient<'_>],
    open: &[&OpenClient<'_>],
) -> UiSurfaceError {
    let labels = mismatched
        .iter()
        .map(|client| client.label())
        .collect::<Vec<_>>()
        .join(", ");
    let advice = mismatched.first().map_or(VersionAdvice::Unknown, |first| {
        let advice = first.advice;
        if mismatched.iter().all(|client| client.advice == advice) {
            advice
        } else {
            VersionAdvice::Unknown
        }
    });
    let others = if open.is_empty() {
        String::new()
    } else {
        format!(
            " Do not open it on another screen unless the person asks. Other open screens: {}.",
            listed(open)
        )
    };
    refusal(
        if mismatched.iter().all(|c| c.mismatch.decode_failed) {
            "UI_CLIENT_OUTDATED"
        } else {
            "UI_CLIENT_VERSION_MISMATCH"
        },
        format!(
            "{what} ({labels}) is open, but nothing was queued. {}{others}",
            advice.reason()
        ),
    )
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
    pub fn clients(&self, audience: &UiAudience<'_>) -> Value {
        let origin = audience.origin_id();
        let registry = self.lock();
        let clients = open_clients(registry.live(), audience);
        let mismatched = mismatched_clients(&registry, &clients, audience);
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
        for client in &mismatched {
            rows.push(json!({
                "client": client.id,
                "name": client.mismatch.name,
                "kind": client.mismatch.kind,
                "origin": origin == Some(client.id),
                "live": false,
                "focused": false,
                "mismatch": client.mismatch.reason,
                "outdated": true,
                "reason": client.advice.reason(),
                "action_required": client.advice.action(),
            }));
        }
        if let Some(origin) = origin.filter(|origin| {
            clients.iter().all(|c| c.id != *origin) && mismatched.iter().all(|c| c.id != *origin)
        }) {
            rows.push(json!({"client": origin, "name": null, "kind": null, "origin": true, "live": false, "focused": false}));
        }
        Value::Array(rows)
    }

    /// The surface a call goes to, or why none.
    pub fn resolve(
        &self,
        target: &UiTarget,
        audience: &UiAudience<'_>,
    ) -> Result<String, UiSurfaceError> {
        let origin = audience.origin_id();
        let registry = self.lock();
        let clients = open_clients(registry.live(), audience);
        let mismatched = mismatched_clients(&registry, &clients, audience);
        let all: Vec<&OpenClient<'_>> = clients.iter().collect();
        let open_summary = if all.is_empty() && !mismatched.is_empty() {
            let labels = mismatched
                .iter()
                .map(|client| client.label())
                .collect::<Vec<_>>()
                .join(", ");
            format!("screens with incompatible actions: {labels}")
        } else {
            listed(&all)
        };
        let not_open = |what: String| {
            refusal(
                "UI_CLIENT_NOT_OPEN",
                format!("{what} is not open; nothing was queued. Open screens: {open_summary}"),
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
                    let mismatched_matching: Vec<&MismatchedClient<'_>> = mismatched
                        .iter()
                        .filter(|client| client.matches_target(target))
                        .collect();
                    if !mismatched_matching.is_empty() {
                        return Err(version_mismatch(
                            target.describe(),
                            &mismatched_matching,
                            &all,
                        ));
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
                    if let Some(mismatched_origin) =
                        mismatched.iter().find(|client| client.id == origin)
                    {
                        version_mismatch(
                            format!("the screen this prompt came from (client {origin})"),
                            &[mismatched_origin],
                            &all,
                        )
                    } else {
                        not_open(format!(
                            "the screen this prompt came from (client {origin})"
                        ))
                    }
                })?
        } else {
            match all.as_slice() {
                [] => {
                    if !mismatched.is_empty() {
                        let mismatched_refs: Vec<&MismatchedClient<'_>> =
                            mismatched.iter().collect();
                        return Err(version_mismatch(
                            "a screen of the person".into(),
                            &mismatched_refs,
                            &all,
                        ));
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
