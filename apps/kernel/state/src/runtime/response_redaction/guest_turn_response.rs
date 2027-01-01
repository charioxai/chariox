// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Allowlist-only guest-turn response redaction and enforcement.
//!
//! Every `LocalDaemonResponse` returned to an agent acting on a guest's words passes through
//! `redact_guest_turn_response`. Only explicitly allowed or projected response variants pass;
//! every other variant (including newly added protocol responses) is refused by default, and
//! `every_local_daemon_response_variant_is_explicitly_decided_for_guest_turns` fails until every
//! protocol response variant has an explicit decision.

use crate::error::DaemonError;
use crate::local::{ControlPlaneResponse, DictationResult, LocalDaemonResponse, VoiceResult};
use crate::runtime::state::kernel_access::guest_turn_gate::guest_turn_refusal;
use crate::workflow_code::WorkflowRegistrySourceScope;

pub(super) fn redact_guest_turn_response(
    response: LocalDaemonResponse,
    caller_room: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    use LocalDaemonResponse as R;

    // Enforce own-Room confinement on any session-bearing response before passing it on.
    if !caller_room.is_empty() {
        if let Some(session_id) = response_session_id(&response) {
            if session_id != caller_room {
                return Err(guest_turn_refusal());
            }
        }
    }

    match response {
        // -----------------------------------------------------------------
        // Explicitly projected / redacted guest-turn responses
        // -----------------------------------------------------------------
        R::ProviderAccountProfilesListed {
            mut profiles,
            mut copies,
        } => {
            for profile in &mut profiles {
                profile.identity_summary = None;
                profile.plan = None;
            }
            copies.clear();
            Ok(R::ProviderAccountProfilesListed { profiles, copies })
        }
        R::ProviderAccountProfile { mut profile } => {
            profile.identity_summary = None;
            profile.plan = None;
            Ok(R::ProviderAccountProfile { profile })
        }
        R::ProviderAuthStatus { mut status } => {
            status.identity_summary = None;
            status.plan = None;
            Ok(R::ProviderAuthStatus { status })
        }
        R::ClientCatalogSnapshot { mut snapshot } => {
            if let Some(accounts) = &mut snapshot.provider_accounts {
                for profile in accounts {
                    profile.identity_summary = None;
                    profile.plan = None;
                }
            }
            Ok(R::ClientCatalogSnapshot { snapshot })
        }
        R::ProviderUsageSnapshot { mut accounts } => {
            for account in &mut accounts {
                account.identity_summary = None;
                if let Some(summary) = &mut account.summary {
                    summary
                        .top_agents
                        .retain(|share| share.session_id == caller_room);
                }
            }
            Ok(R::ProviderUsageSnapshot { accounts })
        }
        R::SessionsListed { mut sessions } => {
            if !caller_room.is_empty() {
                sessions.retain(|session| session.id() == caller_room);
            } else {
                sessions.clear();
            }
            Ok(R::SessionsListed { sessions })
        }
        R::WorkflowRegistryListed { mut entries } => {
            entries.retain(|entry| entry.source_scope != WorkflowRegistrySourceScope::User);
            Ok(R::WorkflowRegistryListed { entries })
        }
        R::WorkflowRegistryEntry { entry } => {
            if entry.source_scope == WorkflowRegistrySourceScope::User {
                return Err(guest_turn_refusal());
            }
            Ok(R::WorkflowRegistryEntry { entry })
        }
        R::ControlPlane { result } => match result {
            ControlPlaneResponse::Capabilities { .. }
            | ControlPlaneResponse::Limits { .. }
            | ControlPlaneResponse::Machines { .. }
            | ControlPlaneResponse::Machine { .. }
            | ControlPlaneResponse::JobCancelled { .. } => Ok(R::ControlPlane { result }),
            _ => Err(guest_turn_refusal()),
        },
        R::Voice { result } => match result {
            VoiceResult::Status { .. } => Ok(R::Voice { result }),
            _ => Err(guest_turn_refusal()),
        },
        R::Dictation { result } => match result {
            DictationResult::Status { .. } => Ok(R::Dictation { result }),
            _ => Err(guest_turn_refusal()),
        },
        R::Watchers {
            mut watchers,
            mut followers,
        } => {
            if !caller_room.is_empty() {
                watchers.retain(|watcher| watcher.session_id == caller_room);
            } else {
                watchers.clear();
            }
            followers.retain(|follower| {
                watchers
                    .iter()
                    .any(|watcher| watcher.source_id == follower.source_id)
            });
            Ok(R::Watchers {
                watchers,
                followers,
            })
        }

        // -----------------------------------------------------------------
        // Explicitly allowed own-Room / safe responses
        // -----------------------------------------------------------------
        resp @ (R::ActivePromptSteered { .. }
        | R::AgentAliased { .. }
        | R::AgentConfigUpdated { .. }
        | R::AgentDeadline { .. }
        | R::AgentDestroyed { .. }
        | R::AgentExtensionGranted { .. }
        | R::AgentExtensionRevoked { .. }
        | R::AgentForked { .. }
        | R::AgentHidden { .. }
        | R::AgentOutputSeenAcknowledged { .. }
        | R::AgentParentChanged { .. }
        | R::AgentProfileUpdated { .. }
        | R::AgentReleaseNotes { .. }
        | R::AgentSettings { .. }
        | R::AgentSpawned { .. }
        | R::AgentTaskUpdated { .. }
        | R::AgentTranscriptEntryPage { .. }
        | R::AgentTranscriptPeek { .. }
        | R::AgentTree { .. }
        | R::AgentUsageSnapshot { .. }
        | R::AgentUtilityCompleted { .. }
        | R::AgentWorkflowCreated { .. }
        | R::AgentsListed { .. }
        | R::AgentsSpawned { .. }
        | R::AppAutomations { .. }
        | R::AppInstallationsListed { .. }
        | R::AppRequestFailed { .. }
        | R::AppViewInspected { .. }
        | R::AppViewPanelSet { .. }
        | R::AttachmentsHeartbeated { .. }
        | R::ClientCatalogRevisions { .. }
        | R::CredentialVaultLocked { .. }
        | R::CredentialVaultStatus { .. }
        | R::DaemonHealth { .. }
        | R::DirectoryTreeRead { .. }
        | R::EnvironmentOperation { .. }
        | R::EventSubscription { .. }
        | R::EventsAcknowledged { .. }
        | R::EventsCursorExpired { .. }
        | R::EventsListed { .. }
        | R::FileEdited { .. }
        | R::FileRead { .. }
        | R::FileTransferred { .. }
        | R::FinishedAgentsDeleted { .. }
        | R::FinishedRoomWork { .. }
        | R::GitInspected { .. }
        | R::InteractionResponded { .. }
        | R::KernelDirectoryListed { .. }
        | R::KernelFileChunk { .. }
        | R::KernelFileStat { .. }
        | R::KernelFileWritten { .. }
        | R::KernelFilesTrashed { .. }
        | R::KernelResourcesWatched { .. }
        | R::KernelTrashRestored { .. }
        | R::MachineAcquisition { .. }
        | R::MachineRoomResources { .. }
        | R::MetaagentCommandsSearched { .. }
        | R::MetaagentEventRead { .. }
        | R::MetaagentEventsAcked { .. }
        | R::MetaagentEventsListed { .. }
        | R::MetaagentTaskUpdated { .. }
        | R::MetaagentTurnBlob { .. }
        | R::MetaagentTurnOverview { .. }
        | R::NativeProviderInteractionResolved { .. }
        | R::NativeProviderServer { .. }
        | R::NothingToStop { .. }
        | R::PaneFeed { .. }
        | R::ProjectEnvironment { .. }
        | R::PromptCancelled { .. }
        | R::PromptCompleted { .. }
        | R::PromptInputHistory { .. }
        | R::PromptSubmitted { .. }
        | R::PromptsSubmitted { .. }
        | R::ProviderCatalog { .. }
        | R::ProviderCommandCatalogs { .. }
        | R::ProviderRun { .. }
        | R::ProviderRunLaunchAccepted { .. }
        | R::ProviderRunLaunched { .. }
        | R::ProviderRunSelectionUpdated { .. }
        | R::ProviderRunsLaunchAccepted { .. }
        | R::QueuedPromptCancelled { .. }
        | R::QueuedPromptSteered { .. }
        | R::QueuedPromptUpdated { .. }
        | R::QueuedWorkflowPromptRemoved { .. }
        | R::QueuedWorkflowPromptUpdated { .. }
        | R::QueuedWorkflowPromptsListed { .. }
        | R::RecallEvents { .. }
        | R::RemoteJobPolicy { .. }
        | R::RoomBrowserArtifact { .. }
        | R::RoomEnvironmentActionCancellationUpdated { .. }
        | R::RoomEnvironmentActionHistoryListed { .. }
        | R::RoomEnvironmentActionSubmitted { .. }
        | R::RoomEnvironmentClipboardRead { .. }
        | R::RoomEnvironmentEvents { .. }
        | R::RoomEnvironmentInputReleased { .. }
        | R::RoomEnvironmentResourceInventory { .. }
        | R::RoomEnvironmentScreenshotCaptured { .. }
        | R::RoomEnvironmentScreenshotChunk { .. }
        | R::RoomEnvironmentSlice { .. }
        | R::RoomEnvironmentState { .. }
        | R::RoomEnvironmentTabAccessibility { .. }
        | R::RoomEnvironmentTakeoverUpdated { .. }
        | R::RoomEnvironmentUpdated { .. }
        | R::RoomSetupUpdated { .. }
        | R::RoomTerminal { .. }
        | R::RoomWorkflowRunsControlled { .. }
        | R::RunCommand { .. }
        | R::RuntimeNotices { .. }
        | R::ScreenshotCaptured { .. }
        | R::SemanticRecallEvents { .. }
        | R::SessionAliased { .. }
        | R::SessionAttached { .. }
        | R::SessionDetached { .. }
        | R::SessionHistoryBlobContent { .. }
        | R::SessionHistoryBlobContents { .. }
        | R::SessionHistoryOutline { .. }
        | R::SessionMembersListed { .. }
        | R::SessionProcessRemoteStarted { .. }
        | R::SessionProcessStartedNow { .. }
        | R::SessionProcessesStopped { .. }
        | R::SessionResolved { .. }
        | R::SessionState { .. }
        | R::SessionUsage { .. }
        | R::SessionViewAttached { .. }
        | R::SkillsV2 { .. }
        | R::StopScopeChanged { .. }
        | R::SubAgentsHidden { .. }
        | R::TerminalCommandCatalog { .. }
        | R::TerminalInputSent { .. }
        | R::TerminalOutput { .. }
        | R::TerminalResized { .. }
        | R::TurnUndone { .. }
        | R::UsageAlertUpdated { .. }
        | R::UserAppViewCallResult { .. }
        | R::UserConfigSchema { .. }
        | R::VaultSecretStatusReported { .. }
        | R::VisibleRegionCaptured { .. }
        | R::WorkflowAliased { .. }
        | R::WorkflowCanvasLayoutUpdated { .. }
        | R::WorkflowCodeApplied { .. }
        | R::WorkflowCodeArtifact { .. }
        | R::WorkflowCodeArtifactCreated { .. }
        | R::WorkflowCodeArtifactDeleted { .. }
        | R::WorkflowCodeArtifactExported { .. }
        | R::WorkflowCodeArtifactImported { .. }
        | R::WorkflowCodeArtifactUpdated { .. }
        | R::WorkflowCodeArtifactsListed { .. }
        | R::WorkflowCodePackageExported { .. }
        | R::WorkflowCodePackageImported { .. }
        | R::WorkflowCodeRebuildPreview { .. }
        | R::WorkflowCodeRun { .. }
        | R::WorkflowCodeSourceBound { .. }
        | R::WorkflowCodeSourceExported { .. }
        | R::WorkflowCodeSourceRebuilt { .. }
        | R::WorkflowCodeSourceUpdatePreview { .. }
        | R::WorkflowCodeSourceUpdated { .. }
        | R::WorkflowCodeValidated { .. }
        | R::WorkflowCreated { .. }
        | R::WorkflowDesignOpAccepted { .. }
        | R::WorkflowDesignOpRejected { .. }
        | R::WorkflowEdgeAdded { .. }
        | R::WorkflowEdgeRemoved { .. }
        | R::WorkflowEndpointAliased { .. }
        | R::WorkflowEndpointBound { .. }
        | R::WorkflowEndpointCreated { .. }
        | R::WorkflowEntryAccepted { .. }
        | R::WorkflowFlushContextUpdated { .. }
        | R::WorkflowGateEntries { .. }
        | R::WorkflowGateModuleStored { .. }
        | R::WorkflowGateState { .. }
        | R::WorkflowGateTested { .. }
        | R::WorkflowHandoffValidated { .. }
        | R::WorkflowNodeAdded { .. }
        | R::WorkflowNodeCanCompleteRunUpdated { .. }
        | R::WorkflowNodeCanEmitIntermediateOutputUpdated { .. }
        | R::WorkflowNodeInstructionsUpdated { .. }
        | R::WorkflowNodeIntermediateOutputSchemaUpdated { .. }
        | R::WorkflowNodeMaxTurnsUpdated { .. }
        | R::WorkflowNodeRemoved { .. }
        | R::WorkflowNodeWaitForAllInputsUpdated { .. }
        | R::WorkflowPromptEnqueued { .. }
        | R::WorkflowPromptQueueCleared { .. }
        | R::WorkflowPromptQueueCreated { .. }
        | R::WorkflowPromptQueueRemoved { .. }
        | R::WorkflowPromptQueueUpdated { .. }
        | R::WorkflowPromptQueuesListed { .. }
        | R::WorkflowRegistryEntryLoaded { .. }
        | R::WorkflowRegistryEntryRun { .. }
        | R::WorkflowResolved { .. }
        | R::WorkflowResponsibleSet { .. }
        | R::WorkflowRun { .. }
        | R::WorkflowRunAttentionCleared { .. }
        | R::WorkflowRunCancelled { .. }
        | R::WorkflowRunInvoked { .. }
        | R::WorkflowRunOutputSchemaUpdated { .. }
        | R::WorkflowRunPaused { .. }
        | R::WorkflowRunResumed { .. }
        | R::WorkflowRunsListed { .. }
        | R::WorkflowScheduleCreated { .. }
        | R::WorkflowSchedulePreviewed { .. }
        | R::WorkflowScheduleRemoved { .. }
        | R::WorkflowScheduleUpdated { .. }
        | R::WorkflowSchedulesListed { .. }
        | R::WorkflowTurnAcknowledged { .. }
        | R::WorkflowWatchdogCreated { .. }
        | R::WorkflowWatchdogRemoved { .. }
        | R::WorkflowWatchdogUpdated { .. }
        | R::WorkflowWatchdogsListed { .. }
        | R::WorkflowsListed { .. }
        | R::WorkspaceCommitMessageGenerated { .. }
        | R::WorkspaceFileContent { .. }
        | R::WorkspaceFileContentNotModified { .. }
        | R::WorkspaceFilesListed { .. }
        | R::WorkspaceGitActionCompleted { .. }
        | R::WorkspaceGitOverview { .. }
        | R::WorkspaceLinkAttached { .. }
        | R::WorkspaceLinkCreated { .. }
        | R::WorkspaceLinkDetached { .. }
        | R::WorkspaceLinkShown { .. }
        | R::WorkspaceLinksListed { .. }
        | R::WorkspaceLiveSyncStatus { .. }
        | R::WorkspaceWorktreeCreated { .. }
        | R::WorkspaceWorktreeDeleted { .. }
        | R::WorkspaceWorktreesListed { .. }) => Ok(resp),

        // Default-deny: every other response variant is withheld on a guest turn.
        _ => Err(guest_turn_refusal()),
    }
}

fn response_session_id(response: &LocalDaemonResponse) -> Option<&str> {
    use LocalDaemonResponse as R;
    match response {
        R::AgentAliased { session, .. }
        | R::AgentConfigUpdated { session, .. }
        | R::AgentForked { session, .. }
        | R::AgentHidden { session, .. }
        | R::AgentProfileUpdated { session, .. }
        | R::AgentWorkflowCreated { session, .. }
        | R::MetaagentTaskUpdated { session, .. }
        | R::QueuedWorkflowPromptRemoved { session, .. }
        | R::QueuedWorkflowPromptUpdated { session, .. }
        | R::RoomSetupUpdated { session, .. }
        | R::SessionAliased { session, .. }
        | R::SessionResolved { session, .. }
        | R::SessionState { session, .. }
        | R::WorkflowAliased { session, .. }
        | R::WorkflowCanvasLayoutUpdated { session, .. }
        | R::WorkflowCodeApplied { session, .. }
        | R::WorkflowCodeRun { session, .. }
        | R::WorkflowCodeSourceBound { session, .. }
        | R::WorkflowCodeSourceRebuilt { session, .. }
        | R::WorkflowCodeSourceUpdated { session, .. }
        | R::WorkflowCreated { session, .. }
        | R::WorkflowDesignOpAccepted { session, .. }
        | R::WorkflowEdgeAdded { session, .. }
        | R::WorkflowEdgeRemoved { session, .. }
        | R::WorkflowEndpointAliased { session, .. }
        | R::WorkflowEndpointBound { session, .. }
        | R::WorkflowEndpointCreated { session, .. }
        | R::WorkflowFlushContextUpdated { session, .. }
        | R::WorkflowNodeAdded { session, .. }
        | R::WorkflowNodeCanCompleteRunUpdated { session, .. }
        | R::WorkflowNodeCanEmitIntermediateOutputUpdated { session, .. }
        | R::WorkflowNodeInstructionsUpdated { session, .. }
        | R::WorkflowNodeIntermediateOutputSchemaUpdated { session, .. }
        | R::WorkflowNodeMaxTurnsUpdated { session, .. }
        | R::WorkflowNodeRemoved { session, .. }
        | R::WorkflowNodeWaitForAllInputsUpdated { session, .. }
        | R::WorkflowPromptEnqueued { session, .. }
        | R::WorkflowPromptQueueCleared { session, .. }
        | R::WorkflowPromptQueueCreated { session, .. }
        | R::WorkflowPromptQueueRemoved { session, .. }
        | R::WorkflowPromptQueueUpdated { session, .. }
        | R::WorkflowRegistryEntryLoaded { session, .. }
        | R::WorkflowRegistryEntryRun { session, .. }
        | R::WorkflowResponsibleSet { session, .. }
        | R::WorkflowRunAttentionCleared { session, .. }
        | R::WorkflowRunCancelled { session, .. }
        | R::WorkflowRunInvoked { session, .. }
        | R::WorkflowRunOutputSchemaUpdated { session, .. }
        | R::WorkflowRunPaused { session, .. }
        | R::WorkflowRunResumed { session, .. }
        | R::WorkflowScheduleCreated { session, .. }
        | R::WorkflowScheduleRemoved { session, .. }
        | R::WorkflowScheduleUpdated { session, .. }
        | R::WorkflowTurnAcknowledged { session, .. }
        | R::WorkflowWatchdogCreated { session, .. }
        | R::WorkflowWatchdogRemoved { session, .. }
        | R::WorkflowWatchdogUpdated { session, .. }
        | R::WorkspaceLinkAttached { session, .. }
        | R::WorkspaceLinkCreated { session, .. }
        | R::WorkspaceLinkDetached { session, .. } => Some(session.id()),
        R::ActivePromptSteered { session_id, .. }
        | R::AgentOutputSeenAcknowledged { session_id, .. }
        | R::AgentTaskUpdated { session_id, .. }
        | R::NothingToStop { session_id, .. }
        | R::PromptSubmitted { session_id, .. }
        | R::PromptsSubmitted { session_id, .. }
        | R::QueuedPromptCancelled { session_id, .. }
        | R::QueuedPromptSteered { session_id, .. }
        | R::QueuedPromptUpdated { session_id, .. }
        | R::SessionProcessRemoteStarted { session_id, .. }
        | R::StopScopeChanged { session_id, .. }
        | R::SubAgentsHidden { session_id, .. }
        | R::TerminalInputSent { session_id, .. }
        | R::TerminalResized { session_id, .. }
        | R::WorkflowDesignOpRejected { session_id, .. } => Some(session_id.as_str()),
        R::Watcher { watcher } => Some(watcher.session_id.as_str()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_local_daemon_response_variant_is_explicitly_decided_for_guest_turns() {
        let response_src = include_str!("../../../../base/src/local/api/types/response.rs");
        let enum_body = response_src
            .split_once("pub enum LocalDaemonResponse {")
            .expect("LocalDaemonResponse enum")
            .1;
        let mut protocol_variants = std::collections::BTreeSet::new();
        for line in enum_body.lines().take_while(|line| *line != "}") {
            let named = line.strip_prefix("    ").unwrap_or_default();
            if named.starts_with(|c: char| c.is_ascii_uppercase()) {
                let end = named.find(|c: char| !c.is_ascii_alphanumeric());
                protocol_variants.insert(&named[..end.unwrap_or(named.len())]);
            }
        }
        assert!(
            protocol_variants.len() >= 520,
            "parsed all response variants"
        );

        const REDACTED: &[&str] = &[
            "ClientCatalogSnapshot",
            "ControlPlane",
            "Dictation",
            "ProviderAccountProfile",
            "ProviderAccountProfilesListed",
            "ProviderAuthStatus",
            "ProviderUsageSnapshot",
            "SessionsListed",
            "Voice",
            "Watchers",
            "WorkflowRegistryEntry",
            "WorkflowRegistryListed",
        ];
        const ALLOWED: &[&str] = &[
            "ActivePromptSteered",
            "AgentAliased",
            "AgentConfigUpdated",
            "AgentDeadline",
            "AgentDestroyed",
            "AgentExtensionGranted",
            "AgentExtensionRevoked",
            "AgentForked",
            "AgentHidden",
            "AgentOutputSeenAcknowledged",
            "AgentParentChanged",
            "AgentProfileUpdated",
            "AgentReleaseNotes",
            "AgentSettings",
            "AgentSpawned",
            "AgentTaskUpdated",
            "AgentTranscriptEntryPage",
            "AgentTranscriptPeek",
            "AgentTree",
            "AgentUsageSnapshot",
            "AgentUtilityCompleted",
            "AgentWorkflowCreated",
            "AgentsListed",
            "AgentsSpawned",
            "AppAutomations",
            "AppInstallationsListed",
            "AppRequestFailed",
            "AppViewInspected",
            "AppViewPanelSet",
            "AttachmentsHeartbeated",
            "ClientCatalogRevisions",
            "CredentialVaultLocked",
            "CredentialVaultStatus",
            "DaemonHealth",
            "DirectoryTreeRead",
            "EnvironmentOperation",
            "EventSubscription",
            "EventsAcknowledged",
            "EventsCursorExpired",
            "EventsListed",
            "FileEdited",
            "FileRead",
            "FileTransferred",
            "FinishedAgentsDeleted",
            "FinishedRoomWork",
            "GitInspected",
            "InteractionResponded",
            "KernelDirectoryListed",
            "KernelFileChunk",
            "KernelFileStat",
            "KernelFileWritten",
            "KernelFilesTrashed",
            "KernelResourcesWatched",
            "KernelTrashRestored",
            "MachineAcquisition",
            "MachineRoomResources",
            "MetaagentCommandsSearched",
            "MetaagentEventRead",
            "MetaagentEventsAcked",
            "MetaagentEventsListed",
            "MetaagentTaskUpdated",
            "MetaagentTurnBlob",
            "MetaagentTurnOverview",
            "NativeProviderInteractionResolved",
            "NativeProviderServer",
            "NothingToStop",
            "PaneFeed",
            "ProjectEnvironment",
            "PromptCancelled",
            "PromptCompleted",
            "PromptInputHistory",
            "PromptSubmitted",
            "PromptsSubmitted",
            "ProviderCatalog",
            "ProviderCommandCatalogs",
            "ProviderRun",
            "ProviderRunLaunchAccepted",
            "ProviderRunLaunched",
            "ProviderRunSelectionUpdated",
            "ProviderRunsLaunchAccepted",
            "QueuedPromptCancelled",
            "QueuedPromptSteered",
            "QueuedPromptUpdated",
            "QueuedWorkflowPromptRemoved",
            "QueuedWorkflowPromptUpdated",
            "QueuedWorkflowPromptsListed",
            "RecallEvents",
            "RemoteJobPolicy",
            "RoomBrowserArtifact",
            "RoomEnvironmentActionCancellationUpdated",
            "RoomEnvironmentActionHistoryListed",
            "RoomEnvironmentActionSubmitted",
            "RoomEnvironmentClipboardRead",
            "RoomEnvironmentEvents",
            "RoomEnvironmentInputReleased",
            "RoomEnvironmentResourceInventory",
            "RoomEnvironmentScreenshotCaptured",
            "RoomEnvironmentScreenshotChunk",
            "RoomEnvironmentSlice",
            "RoomEnvironmentState",
            "RoomEnvironmentTabAccessibility",
            "RoomEnvironmentTakeoverUpdated",
            "RoomEnvironmentUpdated",
            "RoomSetupUpdated",
            "RoomTerminal",
            "RoomWorkflowRunsControlled",
            "RunCommand",
            "RuntimeNotices",
            "ScreenshotCaptured",
            "SemanticRecallEvents",
            "SessionAliased",
            "SessionAttached",
            "SessionDetached",
            "SessionHistoryBlobContent",
            "SessionHistoryBlobContents",
            "SessionHistoryOutline",
            "SessionMembersListed",
            "SessionProcessRemoteStarted",
            "SessionProcessStartedNow",
            "SessionProcessesStopped",
            "SessionResolved",
            "SessionState",
            "SessionUsage",
            "SessionViewAttached",
            "SkillsV2",
            "StopScopeChanged",
            "SubAgentsHidden",
            "TerminalCommandCatalog",
            "TerminalInputSent",
            "TerminalOutput",
            "TerminalResized",
            "TurnUndone",
            "UsageAlertUpdated",
            "UserAppViewCallResult",
            "UserConfigSchema",
            "VaultSecretStatusReported",
            "VisibleRegionCaptured",
            "WorkflowAliased",
            "WorkflowCanvasLayoutUpdated",
            "WorkflowCodeApplied",
            "WorkflowCodeArtifact",
            "WorkflowCodeArtifactCreated",
            "WorkflowCodeArtifactDeleted",
            "WorkflowCodeArtifactExported",
            "WorkflowCodeArtifactImported",
            "WorkflowCodeArtifactUpdated",
            "WorkflowCodeArtifactsListed",
            "WorkflowCodePackageExported",
            "WorkflowCodePackageImported",
            "WorkflowCodeRebuildPreview",
            "WorkflowCodeRun",
            "WorkflowCodeSourceBound",
            "WorkflowCodeSourceExported",
            "WorkflowCodeSourceRebuilt",
            "WorkflowCodeSourceUpdatePreview",
            "WorkflowCodeSourceUpdated",
            "WorkflowCodeValidated",
            "WorkflowCreated",
            "WorkflowDesignOpAccepted",
            "WorkflowDesignOpRejected",
            "WorkflowEdgeAdded",
            "WorkflowEdgeRemoved",
            "WorkflowEndpointAliased",
            "WorkflowEndpointBound",
            "WorkflowEndpointCreated",
            "WorkflowEntryAccepted",
            "WorkflowFlushContextUpdated",
            "WorkflowGateEntries",
            "WorkflowGateModuleStored",
            "WorkflowGateState",
            "WorkflowGateTested",
            "WorkflowHandoffValidated",
            "WorkflowNodeAdded",
            "WorkflowNodeCanCompleteRunUpdated",
            "WorkflowNodeCanEmitIntermediateOutputUpdated",
            "WorkflowNodeInstructionsUpdated",
            "WorkflowNodeIntermediateOutputSchemaUpdated",
            "WorkflowNodeMaxTurnsUpdated",
            "WorkflowNodeRemoved",
            "WorkflowNodeWaitForAllInputsUpdated",
            "WorkflowPromptEnqueued",
            "WorkflowPromptQueueCleared",
            "WorkflowPromptQueueCreated",
            "WorkflowPromptQueueRemoved",
            "WorkflowPromptQueueUpdated",
            "WorkflowPromptQueuesListed",
            "WorkflowRegistryEntryLoaded",
            "WorkflowRegistryEntryRun",
            "WorkflowResolved",
            "WorkflowResponsibleSet",
            "WorkflowRun",
            "WorkflowRunAttentionCleared",
            "WorkflowRunCancelled",
            "WorkflowRunInvoked",
            "WorkflowRunOutputSchemaUpdated",
            "WorkflowRunPaused",
            "WorkflowRunResumed",
            "WorkflowRunsListed",
            "WorkflowScheduleCreated",
            "WorkflowSchedulePreviewed",
            "WorkflowScheduleRemoved",
            "WorkflowScheduleUpdated",
            "WorkflowSchedulesListed",
            "WorkflowTurnAcknowledged",
            "WorkflowWatchdogCreated",
            "WorkflowWatchdogRemoved",
            "WorkflowWatchdogUpdated",
            "WorkflowWatchdogsListed",
            "WorkflowsListed",
            "WorkspaceCommitMessageGenerated",
            "WorkspaceFileContent",
            "WorkspaceFileContentNotModified",
            "WorkspaceFilesListed",
            "WorkspaceGitActionCompleted",
            "WorkspaceGitOverview",
            "WorkspaceLinkAttached",
            "WorkspaceLinkCreated",
            "WorkspaceLinkDetached",
            "WorkspaceLinkShown",
            "WorkspaceLinksListed",
            "WorkspaceLiveSyncStatus",
            "WorkspaceWorktreeCreated",
            "WorkspaceWorktreeDeleted",
            "WorkspaceWorktreesListed",
        ];
        const REFUSED_BY_DEFAULT: &[&str] = &[
            "AccountJoin",
            "AccountKernelRemovalUndone",
            "AccountKernelUnlinked",
            "AccountKernelsListed",
            "AgentFocusCycled",
            "AgentFocused",
            "AgentMoveAborted",
            "AgentMovedToLocal",
            "AgentMovedToRemote",
            "AgentTriggerCreated",
            "AgentTriggerDeleted",
            "AgentTriggerHttpOptionsRead",
            "AgentTriggerInvoked",
            "AgentTriggerReplyRead",
            "AgentTriggerTranscript",
            "AgentTriggerUpdated",
            "AgentTriggerVisitorOpened",
            "AgentVisitorAccessRead",
            "AppAccounts",
            "AppAgentPermissions",
            "AppAgentRules",
            "AppAutomation",
            "AppConfirmationInputChunk",
            "AppConnections",
            "AppDataSnapshotRestored",
            "AppDevPushBuilding",
            "AppDevPushFailed",
            "AppExternalFilesOpened",
            "AppFileExport",
            "AppFileGranted",
            "AppFileGrantsRevoked",
            "AppFolderGrantRevoked",
            "AppFolderGranted",
            "AppFolderGrantsListed",
            "AppFolderRequestDeclined",
            "AppHostActionAccepted",
            "AppInboxOccurrenceAccepted",
            "AppInboxRoutes",
            "AppInstallOperationStatus",
            "AppInstallation",
            "AppInstallationJournal",
            "AppLogs",
            "AppOAuthFlow",
            "AppPackageUploadStatus",
            "AppPublisherEnrollmentStatus",
            "AppSet",
            "AppViewOperation",
            "AppViewPrepareReadyAck",
            "AppWorker",
            "ArchivedSessionsListed",
            "Assistants",
            "BrowserImportConsent",
            "Call",
            "ClientAppView",
            "CloudRelayClientTokenIssued",
            "CloudRelayConnected",
            "CloudRelayLoggedOut",
            "CloudRelayLoginApprovalsListed",
            "CloudRelayLoginApproved",
            "CloudRelayLoginPolled",
            "CloudRelayLoginStarted",
            "CloudRelayStatus",
            "ComponentUpdates",
            "Connector",
            "ConnectorAdapter",
            "ConnectorAdapterRegistered",
            "ConnectorAdapterRemoved",
            "ConnectorAdaptersListed",
            "ConnectorRegistered",
            "ConnectorRemoved",
            "ConnectorTested",
            "ConnectorUpserted",
            "ConnectorsListed",
            "Credential",
            "CredentialEnrollmentInteractionResolved",
            "CredentialRegistered",
            "CredentialRemoved",
            "CredentialSecretDeleted",
            "CredentialSecretStored",
            "CredentialUpserted",
            "CredentialVaultKeySealed",
            "CredentialVaultManaged",
            "CredentialVaultUnlockAtStartUpdated",
            "CredentialVaultUnlocked",
            "CredentialsListed",
            "DebugBundleExported",
            "DeploymentAppsConsent",
            "DeploymentAppsPreview",
            "DeploymentCredentialEnrollmentArmed",
            "Device",
            "Environment",
            "EnvironmentRegistered",
            "EnvironmentRemoved",
            "EnvironmentsListed",
            "EventConnection",
            "EventConnectionAuthorizationObserved",
            "EventConnectionAuthorizationStarted",
            "EventConnectionDependencies",
            "EventConnectionEventReplayed",
            "EventConnectionEvents",
            "EventConnectionRemoved",
            "EventConnectionResourcesPage",
            "EventConnectionTested",
            "EventConnectionsPage",
            "EventDeliveryStatus",
            "EventGeneratorAuthorizationStarted",
            "EventGeneratorCatalogPage",
            "EventGeneratorDetail",
            "EventGeneratorEventsPage",
            "EventGeneratorResourcesPage",
            "ExternalProviderAgentImported",
            "ExternalProviderSessionImported",
            "ExternalProviderSessionsListed",
            "ExternalProviderSessionsRefreshed",
            "FileTransfer",
            "FileTransfers",
            "FolderSync",
            "FolderSyncRemoved",
            "FolderSyncs",
            "FreshRemoteMachineKernelsObserved",
            "GatewayCommandStatus",
            "GatewayFanOut",
            "GatewayKernelForgotten",
            "GatewayKernelJoined",
            "GatewayKernelsListed",
            "GatewayWriteCompleted",
            "HandoffResolved",
            "HomeExtensionAuditListed",
            "InboxCards",
            "KernelAccessCovered",
            "KernelAccessDecisionResponded",
            "KernelAccessGranted",
            "KernelAccessGrantsListed",
            "KernelAccessJobCovered",
            "KernelAccessRevoked",
            "KernelAccessStatus",
            "KernelBrowser",
            "KernelClientConnectionResolved",
            "KernelDeleted",
            "KernelResourceTelemetry",
            "KernelRestarting",
            "KernelRuntimeIdentityObserved",
            "KernelSudoExtended",
            "KernelSudoRequested",
            "KernelSudoRequesterRenewed",
            "LocalUiStateSaved",
            "LocalUiStateSnapshot",
            "MachineNameSet",
            "ManagedContextLaunchTarget",
            "ManagedContextTransferStarted",
            "ManagedContextTransferStatus",
            "McpServer",
            "McpServerInstalled",
            "McpServerUninstalled",
            "McpServerUpdated",
            "McpServersImported",
            "McpServersListed",
            "Messages",
            "Notes",
            "NotificationSources",
            "NotificationSubscriptionTested",
            "NotificationSubscriptions",
            "NotificationTrace",
            "OwnMachineEnrollment",
            "OwnerInteractionsListed",
            "OwnerVault",
            "OwnerViewStatus",
            "PairedClientRecorded",
            "PairedClientRevoked",
            "PairedClientsListed",
            "PairingInviteCreated",
            "PairingInviteJoined",
            "PersonAssetChunk",
            "PersonAssetWritten",
            "PersonContacts",
            "PersonDocSynced",
            "PersonInbox",
            "ProjectArchived",
            "ProjectCreated",
            "ProjectDeleted",
            "ProjectEnvironmentConflict",
            "ProjectEnvironmentSaved",
            "ProjectPinned",
            "ProjectRenamed",
            "ProjectRestored",
            "ProjectWorkspacesUpdated",
            "ProjectsListed",
            "PromptInputHistoryRecorded",
            "PromptSetting",
            "PromptSettingPreview",
            "PromptSettingsListed",
            "PromptSettingsReset",
            "ProviderAccountCopied",
            "ProviderAccountCopyOffers",
            "ProviderAccountCopyWaiting",
            "ProviderAccountCredentialStored",
            "ProviderAccountPortabilityPreflightPassed",
            "ProviderAccountProfileDataDeleted",
            "ProviderAccountProfileRemoved",
            "ProviderCapabilitiesImported",
            "ProviderLoggedOut",
            "ProviderLoginCancelled",
            "ProviderLoginInputSent",
            "ProviderLoginStarted",
            "ProviderLoginStatus",
            "ProviderLoginVaultEntrySent",
            "ProviderLogoutStarted",
            "ProviderProcessesListed",
            "ProviderProcessesTornDown",
            "RelayClientTokenIssued",
            "RelayConfigured",
            "RelayIssuer",
            "RelayStatus",
            "RemoteExtensionManifestSynced",
            "RemoteMachineApproved",
            "RemoteMachineForgotten",
            "RemoteMachineKernelsListed",
            "RemoteMachinesListed",
            "RoomListSessionsListed",
            "RoomListSnapshot",
            "RoomPinned",
            "Script",
            "ScriptRegistered",
            "ScriptRemoved",
            "ScriptValidated",
            "ScriptsListed",
            "SessionAliasSuggested",
            "SessionConfigUpdated",
            "SessionCreated",
            "SessionDeleted",
            "SessionEnded",
            "SessionInviteCreated",
            "SessionInviteJoined",
            "SessionInviteRevoked",
            "SessionRestored",
            "Slice",
            "SliceAuditListed",
            "SliceBackupCreated",
            "SliceBackupRestored",
            "SliceCreated",
            "SliceDeleted",
            "SliceDisplayEndpoint",
            "SliceLogs",
            "SliceProviderAuthImported",
            "SliceProviderAuthRemoved",
            "SliceProviderLoginStarted",
            "SliceStarted",
            "SliceStateReset",
            "SliceStateSaved",
            "SliceStateStatus",
            "SliceStopped",
            "SlicesListed",
            "Store",
            "TerminalPairingLinkCreated",
            "TerminalPairingLinkJoined",
            "TerminalsListed",
            "TriggerDeliveryResent",
            "UiActionAnswered",
            "UiStateUpdated",
            "UiSurfaceRegistered",
            "UiSurfaceUnregistered",
            "UserAppViewClosed",
            "UserAppViewFrontend",
            "UserAppViewOpened",
            "UserAppViewsChanged",
            "UserAppViewsListed",
            "UserConfig",
            "UserConfigUpdated",
            "UserDomainInteractionAnswered",
            "VaultEntryCopied",
            "VaultSecretRequested",
            "VoiceConversation",
            "Watcher",
            "WatcherDryRun",
            "WatcherRemoved",
            "WorkflowNotificationAttached",
            "WorkflowNotificationDetached",
            "WorkflowNotificationSourceRegistered",
            "WorkflowNotifications",
            "WorkflowPublication",
            "WorkflowPublicationCreated",
            "WorkflowPublicationDeploymentBound",
            "WorkflowPublicationDisabled",
            "WorkflowPublicationEndpointRegistered",
            "WorkflowPublicationMaterialized",
            "WorkflowPublicationPackageExported",
            "WorkflowPublicationRuntimeActivated",
            "WorkflowPublicationRuntimeControlled",
            "WorkflowPublicationsListed",
            "WorkflowRegistryEntryAdded",
            "WorkflowRegistryEntryDeleted",
            "WorkspaceDirectoriesSearched",
            "WorkspaceDirectoryCreated",
            "WorkspaceLiveSyncModeUpdated",
        ];

        let mut decided = std::collections::BTreeSet::new();
        for group in [REDACTED, ALLOWED, REFUSED_BY_DEFAULT] {
            for &name in group {
                assert!(decided.insert(name), "duplicate response decision: {name}");
            }
        }
        let missing: Vec<_> = protocol_variants.difference(&decided).copied().collect();
        let stale: Vec<_> = decided.difference(&protocol_variants).copied().collect();
        assert!(
            missing.is_empty() && stale.is_empty(),
            "LocalDaemonResponse guest-turn decision drift: missing={missing:?} stale={stale:?}"
        );

        let src = include_str!("guest_turn_response.rs");
        let fn_body = src
            .split_once("pub(super) fn redact_guest_turn_response(")
            .unwrap()
            .1
            .split_once("fn response_session_id(")
            .unwrap()
            .0;
        assert!(
            fn_body.contains("_ => Err(guest_turn_refusal())"),
            "redact_guest_turn_response must default-deny unknown variants"
        );
        for &name in REDACTED.iter().chain(ALLOWED.iter()) {
            assert!(
                fn_body.contains(&format!("R::{name} {{")),
                "allowed/redacted response {name} missing from redact_guest_turn_response allowlist"
            );
        }
        for &name in REFUSED_BY_DEFAULT {
            assert!(
                !fn_body.contains(&format!("R::{name} {{")),
                "refused response {name} must not be listed in allowlist-only redact_guest_turn_response"
            );
        }
    }

    #[test]
    fn guest_turn_response_allowlist_strips_copies_user_workflows_and_blocks_owner_responses() {
        // 1) ProviderAccountProfilesListed clears copies (cross-machine kernel IDs/progress)
        //    alongside identity_summary and plan.
        let copy = crate::provider_account_copy::ProviderAccountCopyProgress::Failed {
            operation_id: "op-1".into(),
            code: "busy".into(),
        };
        let profile = crate::account_profile::ProviderAccountProfile {
            owner_user_id: "owner".into(),
            provider: "codex".into(),
            profile_id: "work".into(),
            label: "Work".into(),
            origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
            is_default: true,
            auth_state: crate::account_profile::ProviderAccountAuthState::Authenticated,
            auth_error: None,
            credential_kind: None,
            credential_kind_not_reported_reason: None,
            identity_summary: Some("owner@example.com".into()),
            plan: Some("pro".into()),
            detected_provider_version: None,
            last_validated_at_ms: None,
            services: Vec::new(),
            usage: crate::account_profile::ProviderAccountUsageSnapshot::unavailable(
                "work", "codex",
            ),
            materializations: Vec::new(),
            context_transfer: Default::default(),
            preferred_login_method: None,
        };
        let profiles = LocalDaemonResponse::ProviderAccountProfilesListed {
            profiles: vec![profile],
            copies: vec![copy],
        };
        let LocalDaemonResponse::ProviderAccountProfilesListed { profiles, copies } =
            redact_guest_turn_response(profiles, "room-own").expect("profiles allowed")
        else {
            panic!("expected ProviderAccountProfilesListed");
        };
        assert!(copies.is_empty(), "copies must be cleared on guest turn");
        assert_eq!(profiles[0].identity_summary, None);
        assert_eq!(profiles[0].plan, None);

        // 2) WorkflowRegistryListed drops User-scoped entries while keeping Workspace/Builtin.
        let mk_entry = |name: &str, scope: WorkflowRegistrySourceScope| {
            crate::workflow_code::WorkflowRegistryEntryMetadata {
                created_by_agent_id: None,
                name: name.into(),
                version: None,
                source_scope: scope,
                source_kind: crate::workflow_code::WorkflowRegistrySourceKind::SingleFile,
                source_path: "/tmp/wf.ts".into(),
                source_sha256: "abc".into(),
                source_bytes: 10,
                definition_sha256: None,
                created_at_ms: 1,
                updated_at_ms: 1,
                validation: crate::workflow_code::WorkflowRegistryValidationSummary {
                    ok: true,
                    diagnostics: Vec::new(),
                },
                summary: None,
                parameters_schema: None,
            }
        };
        let listed = LocalDaemonResponse::WorkflowRegistryListed {
            entries: vec![
                mk_entry("owner-private", WorkflowRegistrySourceScope::User),
                mk_entry("room-ws", WorkflowRegistrySourceScope::Workspace),
                mk_entry("builtin-wf", WorkflowRegistrySourceScope::Builtin),
            ],
        };
        let LocalDaemonResponse::WorkflowRegistryListed { entries } =
            redact_guest_turn_response(listed, "room-own").expect("listed allowed")
        else {
            panic!("expected WorkflowRegistryListed");
        };
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["room-ws", "builtin-wf"]);

        assert!(
            redact_guest_turn_response(
                LocalDaemonResponse::WorkflowRegistryEntry {
                    entry: mk_entry("owner-private", WorkflowRegistrySourceScope::User),
                },
                "room-own",
            )
            .is_err(),
            "User-scoped WorkflowRegistryEntry must be refused"
        );

        // 3) Owner-only responses (e.g. AccountKernelsListed, SlicesListed, PersonInbox) are
        //    refused by default on guest turns.
        assert!(redact_guest_turn_response(
            LocalDaemonResponse::AccountKernelsListed { kernels: vec![] },
            "room-own",
        )
        .is_err());
        assert!(redact_guest_turn_response(
            LocalDaemonResponse::SlicesListed {
                slices: vec![],
                starts: vec![],
            },
            "room-own",
        )
        .is_err());
        assert!(redact_guest_turn_response(
            LocalDaemonResponse::PersonInbox {
                cards: vec![],
                mutes: vec![],
                app_rules: vec![],
            },
            "room-own",
        )
        .is_err());

        // 4) Watchers response keeps only own-Room watchers, and Watcher refuses cross-Room.
        let mk_watcher = |id: &str, session_id: &str| crate::local::WatcherSummary {
            watcher_id: id.into(),
            source_id: format!("watcher_{id}"),
            kernel_id: "k1".into(),
            session_id: session_id.into(),
            creator_agent_id: None,
            manifest: crate::local::WatcherManifest {
                name: id.into(),
                sentence: "watch file".into(),
                mode: crate::local::WatcherMode::Poll { every_s: 60 },
                command: vec!["sh".into(), "watch.sh".into()],
                events: vec![crate::local::WatcherEventDeclaration {
                    name: "changed".into(),
                    keyed: false,
                }],
                coalesce: crate::local::WatcherCoalesce::Every,
                debounce_s: 0,
            },
            state: crate::local::WatcherState::Draft,
            health: crate::local::WatcherHealth::Ok,
            reading: None,
            last_check_ms: None,
            last_fired_ms: None,
            fired_count: 0,
            dry_run: None,
        };
        let LocalDaemonResponse::Watchers { watchers, .. } = redact_guest_turn_response(
            LocalDaemonResponse::Watchers {
                watchers: vec![
                    mk_watcher("w-own", "room-own"),
                    mk_watcher("w-other", "room-other"),
                ],
                followers: vec![],
            },
            "room-own",
        )
        .expect("own-room watchers allowed") else {
            panic!("expected Watchers");
        };
        assert_eq!(watchers.len(), 1);
        assert_eq!(watchers[0].watcher_id, "w-own");
        assert!(redact_guest_turn_response(
            LocalDaemonResponse::Watcher {
                watcher: mk_watcher("w-own", "room-own"),
            },
            "room-own",
        )
        .is_err());
        assert!(redact_guest_turn_response(
            LocalDaemonResponse::Watcher {
                watcher: mk_watcher("w-other", "room-other"),
            },
            "room-own",
        )
        .is_err());
    }
}
