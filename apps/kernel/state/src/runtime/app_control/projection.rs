// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use chariox_app_runtime::installation::{Installation, ReleaseMetadata, UpdateRecord};

fn release(release: ReleaseMetadata) -> AppReleaseSummary {
    AppReleaseSummary {
        version: release.version,
        publisher_id: release.publisher_id,
        package_digest: release.package_digest,
        schema_version: release.schema_version,
        display_name: release.display_name,
        icon: release.icon,
        window_mode: release.window_mode,
        links: release.links,
        has_view: release.has_view,
    }
}

pub fn installation(value: Installation) -> AppInstallationSummary {
    let data_kept = value.active.is_none() && value.retained.is_some();
    // An uninstalled installation keeps showing the App its data belongs to.
    let (display_name, icon, window_mode, links, has_view) = value
        .data_release()
        .map(|data| {
            (
                data.release.display_name.clone(),
                data.release.icon.clone(),
                data.release.window_mode,
                data.release.links.clone(),
                data.release.has_view,
            )
        })
        .unwrap_or_else(|| (None, None, None, Vec::new(), false));
    AppInstallationSummary {
        channel: value.channel,
        dev_room_id: value.dev_room_id,
        installation_id: value.installation_id,
        app_id: value.app_id,
        generation: value.generation.to_string(),
        active_release: value.active.map(|active| release(active.release)),
        display_name,
        icon,
        window_mode,
        links,
        has_view,
        pending_generation: value
            .pending_generation
            .map(|generation| generation.to_string()),
        admission_paused: value.admission_paused,
        data_kept,
        needs_update: false,
        events: Vec::new(),
        agent_groups: Vec::new(),
    }
}

/// The installation with the outgoing events of its active release, when it has one.
pub fn installation_with_events(
    store: &DurableKernelStateStore,
    owner: &str,
    value: Installation,
) -> AppInstallationSummary {
    let (events, needs_update) = match store.active_app_event_catalog(owner, &value.installation_id)
    {
        Ok(catalog) => (
            catalog
                .outgoing_events()
                .map(|(name, title)| AppEventSummary {
                    name: name.to_owned(),
                    label: title.unwrap_or(name).to_owned(),
                })
                .collect(),
            false,
        ),
        Err(crate::durable_state::app_active_release::ActiveReleaseError::IncompatibleContract) => {
            (Vec::new(), true)
        }
        Err(_) => (Vec::new(), false),
    };
    let agent_groups = if needs_update {
        Vec::new()
    } else {
        crate::runtime::state::app_agent_rules_runtime::current_rules(
            store,
            owner,
            &value.installation_id,
        )
        .map(|(groups, rules)| {
            crate::runtime::state::app_agent_rules_runtime::agent_groups(&groups, &rules)
        })
        .unwrap_or_default()
    };
    AppInstallationSummary {
        needs_update,
        events,
        agent_groups,
        ..installation(value)
    }
}

pub fn update(value: UpdateRecord) -> AppUpdateSummary {
    AppUpdateSummary {
        base_generation: value.token.base_generation.to_string(),
        generation: value.token.generation.to_string(),
        release: release(value.release),
        phase: match value.phase {
            UpdatePhase::Staged => AppUpdatePhase::Staged,
            UpdatePhase::Quiescing => AppUpdatePhase::Quiescing,
            UpdatePhase::Prepared => AppUpdatePhase::Prepared,
            UpdatePhase::Committed => AppUpdatePhase::Committed,
            UpdatePhase::Aborted => AppUpdatePhase::Aborted,
        },
        decision: match value.decision {
            CapabilityDecision::Pending => AppCapabilityDecisionStatus::Pending,
            CapabilityDecision::Approved { .. } => AppCapabilityDecisionStatus::Approved,
            CapabilityDecision::Declined { .. } => AppCapabilityDecisionStatus::Declined,
        },
        created_at_ms: value.created_at_ms,
        updated_at_ms: value.updated_at_ms,
    }
}
