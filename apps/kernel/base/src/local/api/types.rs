// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

use crate::session::{
    PromptQueueItem, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    RuntimeInteractionCustomChoice, RuntimeInteractionLevel, RuntimeProject,
};
use crate::slice::{
    SliceBackendKind, SliceDisplayEndpoint, SliceLogEntry, SliceProviderLoginStart, SliceRecord,
};
use crate::terminal::{RuntimeNoticeRecord, TerminalOutputKind, TerminalOutputRecord};
use chariox_relay::protocol::RelayKernelPresence;

mod account_join;
mod account_kernels;
mod account_transfer;
mod agent_deadline;
mod agent_lifecycle;
mod agent_peek;
mod agent_tree;
mod agent_triggers;
mod agent_utility;
mod apps;
mod assistants;
mod browser_import;
mod calls;
mod capability;
mod cloud_relay;
mod component_updates;
mod config_capabilities;
mod control_plane;
mod created_resource;
mod daemon;
mod device;
mod dictation;
mod event_publication;
mod external_provider_session;
mod file_transfer;
mod folder_sync;
mod history;
mod job;
mod kernel_access;
mod kernel_browser;
mod kernel_computer;
mod kernel_files;
mod kernel_gateway;
mod kernel_resources;
mod local_ui_state;
mod machine_acquire;
mod managed_context;
mod messages;
mod metaagent;
mod native_provider_server;
mod notes;
mod notification_subscription;
mod outside_events;
mod own_machine_enrollment;
mod owner_view;
mod pane_feed;
mod person_contacts;
mod person_doc;
mod person_inbox;
mod project_environment;
mod prompt_control;
mod prompt_settings;
mod provider_control;
mod relay_issuer;
mod remote_access;
mod remote_jobs;
mod request;
mod resource_telemetry;
mod response;
mod room_environment;
mod room_list;
mod room_terminal;
mod run_command;
mod runtime_identity;
mod screenshot;
mod session_control;
mod slice;
mod store;
mod terminal_command_catalog;
mod terminal_interaction;
mod ui_surface;
mod usage_snapshot;
mod vault_secret;
mod voice;
mod voice_conversation;
mod watcher;
mod workflow;
mod workflow_notification;
mod workspace;

pub use account_join::*;
pub use account_kernels::*;
pub use account_transfer::*;
pub use agent_deadline::*;
pub use agent_lifecycle::*;
pub use agent_peek::*;
pub use agent_tree::*;
pub use agent_triggers::*;
pub use agent_utility::*;
pub use apps::*;
pub use assistants::*;
pub use browser_import::*;
pub use calls::*;
pub use capability::*;
pub use cloud_relay::*;
pub use component_updates::*;
pub use config_capabilities::*;
pub use control_plane::*;
pub use created_resource::*;
pub use daemon::*;
pub use device::*;
pub use dictation::*;
pub use event_publication::*;
pub use external_provider_session::*;
pub use file_transfer::*;
pub use folder_sync::*;
pub use history::*;
pub use job::*;
pub use kernel_access::*;
pub use kernel_browser::*;
pub use kernel_computer::*;
pub use kernel_files::*;
pub use kernel_gateway::*;
pub use kernel_resources::*;
pub use local_ui_state::*;
pub use machine_acquire::*;
pub use managed_context::*;
pub use messages::*;
pub use metaagent::*;
pub use native_provider_server::*;
pub use notes::*;
pub use notification_subscription::*;
pub use outside_events::*;
pub use own_machine_enrollment::*;
pub use owner_view::*;
pub use pane_feed::*;
pub use person_contacts::*;
pub use person_doc::*;
pub use person_inbox::*;
pub use project_environment::*;
pub use prompt_control::*;
pub use prompt_settings::*;
pub use provider_control::*;
pub use relay_issuer::*;
pub use remote_access::*;
pub use remote_jobs::*;
pub use request::*;
pub use resource_telemetry::*;
pub use response::*;
pub use room_environment::*;
pub use room_list::*;
pub use room_terminal::*;
pub use run_command::*;
pub use runtime_identity::*;
pub use screenshot::*;
pub use session_control::*;
pub use slice::*;
pub use store::*;
pub use terminal_command_catalog::*;
pub use terminal_interaction::*;
pub use ui_surface::*;
pub use usage_snapshot::*;
pub use vault_secret::*;
pub use voice::*;
pub use voice_conversation::*;
pub use watcher::*;
pub use workflow::*;
pub use workflow_notification::*;
pub use workspace::*;

/// Version 319 adds Git credential enrollment for an existing managed environment.
/// Version 320 adds encrypted browser-cookie delivery to a consent-bound Environment.
/// Version 321 adds admitted private browser-cookie delivery and durable recovery.
/// Version 322 makes Selkies the omitted backend for new headed slices.
/// Version 323 projects bounded provider-run termination metadata with failed turns.
/// Version 325 preserves failed turn lifecycle in retained history outlines.
/// Version 326 adds kernel-owned project environment setup and readiness operations.
/// Version 327 carries the source-selected managed-context plan required for
/// confirmed disposable-worker imports.
/// Version 328 carries the home-authoritative setup attempt through relay
/// recovery and the authenticated worker setup boundary.
/// Version 329 is reserved by the integrated structured relay retryability
/// contract.
/// Version 330 carries home-authoritative managed browser/profile inventory.
/// Version 331 carries recipe and lockfile input attestations for worker setup.
/// Version 332 carries the public camelCase managed-context transfer receipt.
/// Version 333 carries definition-derived executable path entries for worker setup.
/// Version 334 carries kernel-authoritative managed-target resource telemetry.
/// Version 335 adds measured CPU utilization and its sample window to that telemetry.
/// Version 336 adds kernel-verified installed release identity to resource telemetry.
/// Version 340 coordinates the signed managed-activity transition-time contract.
/// Version 342 carries the create-selected trusted managed repository root and
/// returns the persisted root in managed-environment summaries.
/// Version 343 carries the originating home prompt in forwarded worker tool context.
/// Version 344 carries the home-owned Room browser capability in provider-run responses.
/// Version 345 carries provider/Cloud owner-bound correlation metadata.
/// Version 346 adds an explicit fresh relay kernel inventory observation.
/// Version 347 requires home persistence acknowledgment before leased setup validation.
/// Version 348 projects owner-authorized managed activity and operation history.
/// Version 349 binds CLI relay and display requests to a persisted terminal key.
/// Version 350 exposes paired writable-layer and persistent-home slice caps in user config and
/// coordinates the signed managed quiescence HTTP contract.
/// Version 351 adds home-bound disposable Cloud worker controls and managed keep-running.
/// Versions 344–365 also exist on a divergent Apps branch and do not imply these controls.
/// Version 366 adds explicit kernel control capabilities to RelayStatus.
/// Version 367 adds bounded, explicitly negotiated Unix guarded-control sessions.
/// On the Apps branch, versions 344-367 carried the Apps contracts instead; a
/// kernel at version 410 or later implements both lines:
/// Version 344 merges the Chariox Apps contracts (branch protocols 288-297:
/// App installation, upload, bindings, events, HTTP/Fetch, kernel operation
/// approvals and publisher enrollment) onto the main protocol line.
/// Version 345 adds owner-scoped App worker control (status/start/stop/restart)
/// and App automation list/configure/disable requests.
/// Version 346 added the room-controller `app_view` command.
/// Version 347 adds owner-scoped `UninstallApp` at an expected generation.
/// Version 348 adds `GetAppLogs` for the App's own `log.write` entries.
/// Version 349 adds `BeginAppUpdate`, a local release replacement.
/// Version 351 marks App view Tabs in the Room snapshot: `EnvironmentTab.app`
/// with the installation and the reserved private conversation panel.
/// Version 352 adds `CreateAgentWorkflow`: a visible one-node workflow for an
/// agent that gets a trigger or deployment, with `WorkflowDefinition.origin`.
/// Version 353 adds the installation inbox: `CreateAppInboxRoute`,
/// `RemoveAppInboxRoute`, `ListAppInboxRoutes` and `TestAppInboxRoute`.
/// Version 354 adds user-selected file grants: `GrantAppFile` answers an App's
/// `host.pick_file` request with the chosen files (`AppFileGranted`).
/// Version 355 adds `SaveAppFileExport`: the owner takes a copy of a file an
/// App offered with `files.export` (`AppFileExport`).
/// Version 356 reconnects App views: the room-controller `app_view` command
/// gains `reload`, which serves an open view the current generation's assets.
/// Version 357 adds `GetRoomEnvironmentTabAccessibility`: a Room Tab's
/// accessibility outline for terminals (`RoomEnvironmentTabAccessibility`).
/// Version 358 lets an App inbox route subscribe to an event generator
/// connection (`CreateAppInboxRoute.connection`, `AppInboxRouteSummary.connection`).
/// Version 359 lets an owner grant an App one of their event generator
/// connections (`GrantAppConnection`, `RevokeAppConnection`,
/// `ListAppConnections` → `AppConnections`); the App acts through it only with
/// the actions its signed `capabilities.connections` declares.
/// Version 360 adds `MoveEventBindingToApp`: a workflow event binding becomes
/// an App inbox route on the same generator connection
/// (`EventBindingMovedToApp`).
/// Version 361 adds `GetAppSet`: the owner's App set, a versioned description
/// of each active installation's release, approved capabilities and
/// configuration (`AppSet`).
/// Version 362 adds an optional `filter` to event generator resources: the
/// filter that narrows a binding to a resource sharing its connection scope.
/// Version 363 adds `delete_data` to `UninstallApp` and `data_kept` to App
/// installation summaries: an uninstalled installation keeps its data for a
/// reinstall unless the owner deletes it.
/// Version 364 removes the workflow event reply surface: event bindings, their
/// create request and publication binding templates lose the reply mode, the
/// relay workflow turn context loses its reply capability, and the reply
/// runtime tool is gone. Workflows cannot post `notification.reply` at all:
/// bindings refuse to enable it and `event_action` refuses it; replies go
/// through the generator's App.
/// Version 365 retires direct workflow event bindings: the binding requests
/// and responses, `MoveEventBindingToApp` and the `event_context` /
/// `event_action` runtime tools are gone. Events reach workflows only through
/// App inbox routes and App automations. Connection dependencies
/// (`EventConnectionDependency`), `attached_trigger_count` and the event
/// delivery status count App routes and grants; `EventConnectionRemoved` loses
/// `deactivated_bindings`. Relay peer protocol 69 drops the same flags.
/// Version 366 pins a workflow publication's App plan
/// (`WorkflowPublicationDefinition.apps`, `chariox.publication-apps.v1`) at the
/// first deployment preparation (a client `ExportWorkflowPublicationPackage`):
/// the Apps granted to its agents or feeding it through App automations, with
/// release, signer, capabilities digest and configuration. App-bound workflows
/// export `apps.json` and `capabilities.apps` in the deployment contract;
/// requirements follow the publication snapshot's agents.
/// Version 367 adds `PreviewDeploymentApps` (`DeploymentAppsPreview`: a
/// publication's App plan with capabilities, before any export) and
/// `PrepareDeploymentApps` (`DeploymentAppsConsent`): one
/// kernel prompt asks the owner to deploy a workflow together with the Apps of
/// its pinned App plan and to share their connections with the copy; the
/// answer is recorded durably. A deployment copy's install of exactly a
/// consented release, whose capabilities the owner approved interactively
/// before, is approved by the `kernel_deployment_consent:<interaction>`
/// policy. Copy installations are tagged with their deployment: absent from
/// `ListAppInstallations`, marked by `AppSetInstallation.deployment_id`.
/// Version 368 adds Cloud-coordinated managed release update requests.
/// Version 369 coordinates canonical signed relay daemon identity admission.
/// Version 370 drains pending terminal output and projects managed runtime start observations.
/// Version 371 adds native process identity to authenticated product status and
/// the value-free Project environment layer and inputs (MP-08).
/// Version 372 adds session-bound post-launch Project Environment adjustment (MP-08).
/// Version 373 adds worker Environment queries and room-list pending review visibility (MP-08).
/// Version 374 binds Computer credential approval to a native display target (MP-08).
/// Version 375 normalizes primitive MCP script results to object structured content (MP-08/MP-10).
/// Version 376 adds receiving-kernel provider login interaction projection and
/// restores single terminal workflow event delivery (MP-08/MP-10/MP-11).
/// Version 377 makes App plans per release: each owner export packages the
/// owner's current App set and records that plan by package digest
/// (`WorkflowPublicationDefinition.release_app_plans`; `apps` is the latest).
/// Bind, recovery and rollback use the release's own plan, and a release with
/// exactly the App releases the owner approved before for the deployment is
/// consented without asking again. `PreviewDeploymentApps.package_digest`
/// also returns that release's plan (`DeploymentAppsPreview.release_plan`).
/// Version 379 adds the Room browser bar: `SetRoomBrowserBar` and the
/// snapshot's `browser_bar_visible` (a change emits `TabsChanged`).
/// Version 380 lets Apps place their agent panel (`ui.agentPanel`,
/// `chariox.panel` from the page) and the user move or minimize it
/// (`SetAppViewPanel`); `EnvironmentAppPanel` carries `placement` and
/// `minimized`, and an App that shows no panel has none.
/// Version 381 adds the install operation phase `queued`: approved and waiting
/// to start (for example for a free App worker slot), which earlier kernels
/// reported as `awaiting_approval`, then as `starting`.
/// Version 393 adds `AgentInstance.failed_requests` (`{prompt_id, excerpt,
/// reason}`, omitted when empty): requests whose turn failed before completing
/// are dropped. The failed turn gets a "Request not carried out" provider-error
/// transcript entry, and the agent's next turn delivered to its provider
/// carries a one-time hidden note not to act on them unless the user asks
/// again; the field clears once a provider accepted that turn.
/// Version 394 adds `RevokeAppFileGrants` (`AppFileGrantsRevoked`): the owner
/// ends an installation's file requests and the grants its App has not
/// imported, all of them or one request's.
/// Version 397 makes agent substitutes per-turn only: a turn that fails with a
/// provider error is rerun on the next substitute in order, and the next turn
/// starts on the agent's configured profile again. `AgentSubstituteAction`
/// loses `Activate` and `Primary`; `AgentInstance` loses `primary_provider`,
/// `primary_model`, `primary_effort`, `primary_account_profile`,
/// `active_substitute_index` and `last_substitution`. An agent persisted on a
/// substitute loads on its primary profile.
/// Version 407 binds native approvals to the originating turn and provider run.
/// Version 407 exposes `AppWorkerPhase::Quarantined` after the supervisor's
/// restart limit is exhausted. Recovery uses the existing explicit start action.
/// Version 409 adds owner-mediated App clipboard and link acceptance.
/// Version 410 adds owner-scoped named saved App data snapshot restore.
/// Version 411 combines Apps Phase 1 and Browser/Computer G2 with secret observation masks.
/// Version 402 adds KA connection classes and critical-approval audit attribution.
/// Version 403 adds shared owner passkey popup projection.
/// Version 404 adds process-bound external access grants and lifetime configuration.
/// Version 412 enforces local credentials and admitted terminal authority.
/// Version 413 adds terminal sudo turns and critical approval receipts.
/// Version 415 adds external sudo requests and requester attribution.
/// Version 416 refuses evicted App control replays with `receipt_expired`.
/// Version 435 combines Apps, Browser artifacts, bounded Computer holds, and
/// the allowlisted public provider-run DTO (MP-08/MP-10/MP-11).
/// MP-08/MP-10/MP-11: version 443 combines main 435 with the multidomain
/// host browser, App views, Notes, grants, captures and DOM mirror contract.
/// MP-08/MP-11: reserved version446 adds owned Linux desktop targets and input.
/// MP-08/MP-10/MP-11: version 447 adds bounded stripe display to that contract.
/// MP-08 / MP-10 / MP-11: Room AT-SPI and per-agent Computer revoke.
/// MP-08 / MP-11: version 461 adds bulk Room Computer restore (`agent_id: null`).
/// MP-08/MP-10: version 466 makes display frame events binary (raw payload
/// segments) and adds lossless WebP tiles and scroll move rectangles.
/// MP-08/MP-10/MP-11: version 474 adds the protected desktop display subscription.
/// MP-08/MP-10: version 475 adds pushed display (`display_ack` drives the
/// kernel push pump of a relay display subscription; `display_next` remains).
/// Version 450 adds immutable room spawn/object creators and regular room tools
/// behind the transitional room-agent-tools flag (MP-08/MP-10/MP-11 A01).
/// Version 462 adds user-requested capability grant causes, absolute grant
/// expiry and the `not_requested` refusal (MP-08/MP-10/MP-11 A05).
/// Version 452 adds durable agent events, enforced turn dispositions and
/// kernel-emitted workflow notifications (MP-08/09/10/11 A02).
/// Version 459 adds kernel-owned timer/process wakes with proof-of-life and
/// delivery receipts on `RuntimeSession.agent_wakes` (MP-08/09/10/11 A03).
/// Version 451 grants the whole local kernel and routes access popups without sessions.
/// Version 470 adds structured OS requester identity to access decisions.
/// Version 472 advertises identity-preserving terminal relay renewal with
/// explicit capability negotiation and recoverable target-offline handshakes.
/// Version 484 replaces one-turn sudo with hour-scale windows bound to owner
/// work, fresh-passkey extension, session status and no agent approvals
/// (MP-08/MP-10/MP-11 A04).
/// Version 487 adds value-free Project Environment aggregates and reserves the
/// complete Environment operation contract on top of 472 (developed as 471;
/// MP-02/MP-03/MP-08/MP-10/MP-11).
/// Version 493 reconciles the agent-model union, task/wake projections and leased watchers (MP-08/MP-09/MP-10/MP-11).
/// MP-08/MP-10/MP-11: version 447 added bounded stripe display, App views,
/// Notes, grants, captures and DOM mirrors; 466 added binary display frames,
/// WebP tiles and scroll rectangles; 475 added relay display push/ACKs.
/// Version 490 added bounded relay response framing and socket-local receipts.
/// Version 491 combined native display and agent-tab provenance/activity.
/// Main's version 491 (#974) adds credential-free Cloud kernel ownership
/// projections, receiving CLIENT key-bound pivots, Cloud-free terminal pairing
/// and provider account portability preflight, and requires a distinct relay
/// subscription identity for every fresh encrypted binding while retaining the
/// logical session replay cursor. It also restores workflow notifications, Room
/// workflow inventory and controls, opt-in Cloud device denial and exact
/// home-prompt cancellation admission (MP-08/MP-10/MP-11).
/// Version 506 integrates those contracts, including main's 491, with the 493
/// agent-model union; generated consumers follow this coordinator-allocated
/// acceptance version.
/// Version 511 orders a DOM mirror read behind its viewer's earlier mirror input,
/// so a client sends the read with the key and gets its echo in one round trip
/// (MP-08/MP-10/MP-11).
/// Version 517 combines App Tab calls/grants and ordered reads with DOM mirror v2
/// author CSS, live controls, compact deltas, native density and long-poll credits.
/// MP-08/MP-10/MP-11: allocated 525 carries shared producer resumption on
/// the display integration train (519 region clients precede this final step).
/// MP-08/MP-10/MP-11: allocated 528 adds the Browser state's `chrome_window` (the
/// native band's window epoch and active Tab) and `browser_lockdown` fields.
/// MP-08/MP-10/MP-11: allocated 529 adds page display region_offset placement.
/// Allocated 530 adds band middle/right click and drag (`KernelBrowserInput`), the
/// `browser_auxiliary` display target and the state's `chrome_window.auxiliary`.
/// MP-08/MP-10/MP-11: allocated 532 bounds multiplexed opaque relay transfers.
/// Allocated 535 registers525 resumption, worker attach and initial push credit once.
/// MP-08/MP-10/MP-11: allocated536 captures only the visible page on the owned desktop.
/// MP-08/MP-10/MP-11: allocated 540 keeps the omnibox list's `chrome_window.auxiliary`
/// entry (visible height 0) while the address bar has the person's keys.
/// MP-08/MP-10/MP-11: allocated 550 versions the mirror v2 wire extensions (navigation preview,
/// font requirements, known sheets, flush, snapshot completion); clients require it for mirror v2.
/// MP-08/MP-10/MP-11: allocated 552 adds the Browser reply's `parked_input` (input this observer has
/// parked behind a busy renderer); the viewer holds its preview handover until it is admitted.
/// MP-08/MP-10/MP-11: allocated 556 adds `KernelBrowser` `state_wait`: a parked state read
/// replacing the viewer's 250 ms poll.
/// MP-08/MP-10/MP-11: allocated 567 adds the mirror v2 `fonts` op's `absent` (stack families the native machine lacks).
/// MP-08/MP-10/MP-11: allocated 596 reads a session state's revision before the state, so a state is never
/// older than its `agent_activity_revision`, and lets `AttachSessionView` ask for `latest_prompt_count` turns.
/// Allocated 594 adds `Dictation`: kernel speech-to-text with an on-demand model download.
/// Allocated 603 adds speech-service selection, owner Vault metadata, setup state and recording context.
/// Allocated 610 unions the staging features 588-603 with the new-UI contracts.
/// Agent-model line (537, relay peer 145) contracts were integrated in 570/178:
/// task/wake, completion, leased-watcher, paired-display and historical-workflow projections, owner-only 520/128 direct carriers
/// and owner-managed contexts.
/// Room terminal service (`RoomTerminal`, formerly provisional 569) is retained.
/// The event-core line (561, relay peer 169) is merged too: task/wake driver sources (`AgentWake.summary`/`detail`) and the
/// `agent_task_updated` delta event.
/// Allocated 573/181 binds leased assessment wire identities to the home check.
/// Allocated 585 adds outside event subscriptions and executor-local agent deadlines.
/// Allocated 591 adds the outside `steer` event.
/// Allocated 609 adds explicit same-owner Vault-backed provider account copy.
/// Allocated 614 unions the staging 610 line with the external agents 609 line.
/// MP-08/MP-10/MP-11: allocated 629 adds the shared browser viewport resize mutation, the mirror v2 viewport-first
/// snapshot (`viewport_first`, `deferred` records, `snapshot_viewport_complete`) and `:visited` links (`visited_links`).
/// Protocol 629 also includes protocol 627 attachment byte sizes in shared history.
/// MP-08/MP-09/MP-10/MP-11: landing union 636 carries 630 (shared browser dialogs), 631 (grant-scoped kernel
/// health events), 632 (binary Room exec) and 636 (archived-agent discovery); every earlier contract is retained.
/// Protocol 641 adds `CoverKernelAccessProcess`: a grant covers a named background process by identity.
/// Recipient account offers and kernel-owned copy consent.
/// MP-08 / MP-09 / MP-10 / MP-11: 780 persists semantic session activity; public snapshot schema 14.
/// Local 1015 (relay peer 452, Landing 14): display_subscribe adds `viewer_density_stills` (row 341: the whole-page video at rest is
/// sharp for a viewer above the page's density).
/// MP-08/MP-10/MP-11: 720 adds the Tab display (display_subscribe tab_display, display_park; P1 of
/// docs/BROWSER_LATENCY_GAP_PLAN.md).
/// MP-08/MP-09/MP-10/MP-11: allocated 811 adds structured provider login retry feedback.
/// MP-08/MP-09/MP-10/MP-11: landing union 642 carries 630 (shared browser dialogs), 631 (grant-scoped kernel
/// health events), 632 (binary Room exec), 636 (archived-agent discovery), 640 (the typed cause, retryable flag and
/// reset time of a failed turn on its outside event and history) and 642 (the turn outcome: one typed `kind`, `retryable`
/// and `reason` for every turn that ends, with the prompt and turn id on the outside event); every earlier contract is retained.
/// Protocol 643 answers `CancelActivePrompt` for a parked task with `AgentTaskUpdated`; 506 leaves the predecessor list to
/// keep it within the 32-entry policy.
/// Allocated 637 adds the optional `native_checkpoint_binding` on provider launch requests (native provider checkpoints).
/// Allocated 638/240 adds durable agent Move and Return: the `AgentMove` peer carrier, `MoveAgentToLocal` and its
/// `abort_pending` cancellation, and Project materialization on the target.
/// Allocated 639/241 composes a Move onto a target kernel with native Project setup: resource receipts, probe gating and
/// the kernel-held deferred Move published on the agent (`agent_move`).
/// MP-08/MP-09/MP-10/MP-11: 721 pairs bounded raw binary relay chunks with relay capability 97.
/// MP-08 / MP-09 / MP-10 / MP-11: 780 persists semantic session activity (public snapshot schema 14).
/// MP-08/MP-09/MP-10/MP-11: allocated 910 adds the optional `images` data-URL list and `images_omitted` count to the
/// provider tool payload (Claude tool results), and Codex web search and image view tool calls with their lifecycle status.
/// Allocated 880 adds owner-scoped listing and replay of the webhooks an integration received
/// (`ListEventConnectionEvents`, `ReplayEventConnectionEvent`); the predecessor list keeps only the
/// current release (636) and the one before it (629).
/// MP-08 / MP-09 / MP-10 / MP-11: 800 adds process limits, Health observations and owned process controls.
/// Request timing distributions and bounded sampled health diagnostics.
/// MP-08/MP-09/MP-10/MP-11: landing union 911 carries 910 with 880 (integration received events), 800
/// (session process samples and controls, `memory_limit` and `outside_end` terminations) and 890 (daemon
/// health request timings and durable writer queue).
/// Allocated 913 adds `processes` to the `SessionState` response: the same rows the live
/// `session_processes_changed` feed shows, readable by a one-shot request.
/// Version 919 removes the user-side browser frame stream: `KernelBrowserCommand::Subscribe` and `Poll`
/// (and `KernelBrowserDisplayRequest::Subscribe`) no longer parse, so a client that sends them is refused; `DisplayAck`
/// gains `paused` (nobody watches: the push pump goes dormant, the acknowledgement still renews the lease).
/// MP-08/MP-10/MP-11: allocated 920 carries the page's document mode on mirror resets (`document_mode`, the viewer
/// frame lays out in the page's mode) and adds `KernelBrowser` `pointer_cursor`, the CSS cursor at a point for a
/// viewer that shows the page as video.
/// Version 923 adds `UnlockCredentialVault`: the owner's own client unlocks the kernel's
/// existing Vault with no session or agent (`CredentialVaultUnlocked`).
/// Version 929 adds `RequestVaultSecret` and `GetVaultSecretStatus` for an outside agent that needs a Vault value
/// the owner types in a connected client or on a link's page, and `PasskeyPromptKind::VaultSecret` for that popup.
/// Landing union 923 carries 913 (`SessionState` `processes`), 917 (direct browser sessions over WebRTC),
/// 919 (user-side browser frame stream removed, `display_ack` `paused`), 920 (mirror `document_mode`,
/// `pointer_cursor`) and 923 (session-less Vault unlock).
/// MP-08/MP-09/MP-10/MP-11: 925 marks a hot reload's relay close (`kernel_reload`), which the relay
/// forwards to the kernel's subscribed clients so they retry within the swap.
/// Version 926 makes the direct data channel's liveness a contract: the kernel pings
/// every second ahead of queued frames and ends a peer silent for 3 s; browsers leave
/// a direct path silent for 2.5 s (TR-16).
/// Version 927 adds admission: `SessionProcess.state` (`running`, `held` or `paused`, with the
/// reason, place in line, need and free room) and `StartSessionProcessNow` (`SessionProcessStartedNow`).
/// Allocated 928 adds `question` (the decision as the person sees it) to a pending outside `Interaction`
/// event and `resolution` (`via`, `choice_id`) to a resolved one; an answer to a closed decision fails with
/// the stable `interaction_closed`.
/// Allocated 930 adds agent triggers; `/wait-in` and `/wait-every` become schedule triggers.
/// Allocated 931 adds trigger deliveries the person can resend and removes the `/wait` schedule shape.
/// Allocated 932 adds the HTTP trigger source and `InvokeAgentTrigger`/`ReadAgentTriggerTranscript`.
/// Landing union 932 carries 925 (hot reload `kernel_reload`), 926 (direct
/// data channel liveness), 927 (process admission), 928 (outside interaction `question`/`resolution`), 929 (Vault
/// secret requests) and 930 to 932 (agent triggers).
/// Browser header 933 adds the portable active Tab, history bounds and bounded favicon PNGs to the
/// `KernelBrowser` state (`active_tab_id`, `can_go_back`, `can_go_forward`, `favicon_png_base64`).
/// MP-08/MP-10/MP-11: 934 acknowledges the leased projection drain (peer 383).
/// MP-08/MP-10/MP-11: 935 binds the leased prompt completion to its exact prompt and worker run (peer 384).
/// MP-08/MP-10/MP-11: 936 adds non-blocking task-owned questions (`asking_task_id` on interactions, answered
/// through `RespondToInteraction`; peer 385).
/// Browser downloads 937 adds bounded Room artifacts and cancellation.
/// MP-08/MP-10/MP-11: 938 lets the kernel pick an access holder from the peer's host ancestry, own
/// `--no-wait` requests and report one holder's status (`GetKernelAccessStatus`; peer 387).
/// MP-08/MP-10/MP-11: 941 adds person Vault fill and audience-specific display masking (peer 390).
/// MP-08/MP-09/MP-10/MP-11: 943 adds the `env` and `file` credential uses and injection kinds (Vault capture/use by command and file).
/// Resource register 944 adds project-scoped record/list/revoke tools and metadata.
/// Vault TOTP 945 adds computed factor input and sibling backup-code credentials.
/// VAUDIT S3 948 adds the kernel-browser Vault capture_browser and fill_field tools.
/// Protocol 950 advertises the answering kernel protocol in RelayStatus.
/// MP-08 / MP-09 / MP-10 / MP-11: 954 adds nullable cumulative process disk I/O (peer403).
/// MP-08/MP-09/MP-10/MP-11: 960 integrates Machines and canonical owner/agent Vault uses (peer409).
/// MP-08/MP-09/MP-10/MP-11: 963 binds every captured Vault entry to one declared use (peer412).
/// Connected service machine requests use the ordinary Chariox access grant.
/// MP-08/MP-09/MP-10/MP-11: 965 integrates declared Vault uses and enrolled-kernel machine authority (peer414).
/// 971 replaces AddSshMachine/RemoveSshMachine with IssueOwnMachineEnrollment (peer420).
/// MP-08/MP-09/MP-10/MP-11: 966 integrates WASM Apps with Landing965 (peer415).
/// Environments 972 replace the Project Environment requests with one saved record per Project,
/// its presence on this kernel and Setup runs (peer421 drops the leased Project environment requests).
/// Environments 973 add Import from another kernel of the same user and Draft with agent (peer422).
/// Protocol 990 binds Environment file chunks to their complete content digest (peer 429).
/// MP-08 / MP-09 / MP-10 / MP-11: 996 carries bounded lossless peer snapshots.
/// Protocol 987 adds exact owner cancellation of retained agent tasks and timers.
/// MP-08/MP-09/MP-10/MP-11: 986 adds the person-only kernel browser `show_tab` op (peer415).
/// OSS boundary: 967 removes the 25 retired Cloud controls (human session invites and collaborators, relay pairing,
/// managed-environment and disposable-worker requests) and their responses; peer 416 pairs the embedded union.
/// MP-08/MP-10: 981 names a quirks-mode frame document in its mirror v2 record (`compat`), so the viewer lays frames out in their source's mode.
/// Allocated 983 gives a waiting command one row: `SessionProcessState` `held` and `paused` carry the
/// same fields (reason, place in line, need, free, command line, folder, waiting since), and an
/// outside `process` event carries that row (peer424).
/// Allocated 985 adds what a process holds on disk to its row: `disk_written_bytes`,
/// `deleted_open_bytes` (deleted files it keeps open) and `outlived` (it kept running after the
/// command that started it ended). The peer protocol is unchanged (424).
/// Allocated 991 carries current disk occupancy in the existing process feed.
/// MP-08/MP-09/MP-10/MP-11: 974 adds the agent reach identity and "ask before agents acquire machines"; 966 integrated WASM Apps (peer415).
/// MP-08 / MP-09 / MP-10 / MP-11: 989 integrates working-agent activity with reach.
/// Vault unlock 984 makes the owner pick a duration on every unlock (`UnlockCredentialVault.duration`,
/// the unlock options in `CredentialVaultStatus`, a duration on Vault-unlock choices; peer425).
/// MP-08/MP-09/MP-10/MP-11: 992 adds positive browser-card verification conditions and non-secret receipts (peer431).
/// MP-08/MP-09/MP-10/MP-11: 993 keeps lifecycle capabilities discoverable without an acquisition offer (peer432).
/// Environments 982 hold an operation read until it changes, add MCPs and Skills that project files declare, and Check without a model (peer423 carries them in the record).
/// MP-08/MP-09/MP-10/MP-11: 994 adds per-exit workflow notification sources, agent notification triggers and drops subscription options (peer422).
/// MP-08/MP-09/MP-10/MP-11: 998 adds source-side listeners and durable queued notification expiry (peer 437).
/// MP-08/MP-09/MP-10/MP-11: 1000 lets an outside agent's grant follow notification sources and read their occurrences as events,
/// lets an owner-managed copy select event connection records, adds the parent edge with SetAgentParent, the spawn key,
/// child_finished and the inbox sender relation, the sub-agent tree read and its change event, and carries Vault
/// provider logins to a new managed machine (peer 439).
/// MP-08/MP-09/MP-10/MP-11: 1001 carries peers across rooms and kernels of one owner (spawn --room, messages, steer,
/// cancel and follow, `peer_event`), the `agent_tree_changed` event and the `kernel_access_sub_agent` refusal (peer 440).
/// Temporary 1002 (landing 7): workflow entry gates (`WorkflowGate`, gated entry acceptance, typed event
/// data), `exec_place` with `placeable_on` on held launches, and a sub-agent tree node's mode, permission
/// level and effort.
/// 1003 (Landing 8): `HideAgent`/`AgentHidden` and the agents' `hidden` flag replace the agent archive;
/// machines have no aliases (`RenameRemoteMachine` is gone); a notification trigger's summary carries
/// `source_available`; an agent's activity carries `liveness` and health lists `silent_agents`; an App
/// install that waits for its owner is a passkey prompt (`app_install`); App summaries carry
/// `display_name` and `icon`; the Vault reports `awaiting_passphrase`; a gateway request and its answer
/// may carry bytes as bytes (`framed_plaintext_v1`).
/// 1005 (Landing 9): Files on a machine are listed with a revision and a mode per entry and in pages
/// (`ListKernelDirectory.offset`), never reach the kernel's own state or Vault, and a file or folder is
/// copied or moved between the owner's machines by a kernel-owned transfer job
/// (`StartFileTransfer`, `GetFileTransfer`, `ListFileTransfers`, `CancelFileTransfer`). Room setup
/// (`CreateSession.setup`, `RuntimeSession.room_setup`, `RetryRoomSetup`, `DismissRoomSetup`),
/// `SuggestSessionAlias`, and `git_available` on the launch target. A yield without a deadline
/// reports `wait.deadline_ms` as `null`. A sub-agent tree node carries its `account_profile`,
/// `workspace_id`, `worktree_id` and `worker_kernel_id`, and an agent's wait is a `provider_tool` row of its
/// transcript.
/// 1006 (Landing 10): generic runtime identity observation (`ObserveKernelRuntimeIdentity`) and opaque
/// enrollment authority evidence; the kernel resource feed (`kernel_resources` subscription,
/// `WatchKernelResources`, `KernelResourcesWatched`, `kernel_resource_changed`) for the Vault, provider
/// accounts and Apps; the owner ends a wait with `CancelAgentWait` (the agent is not woken), an agent's
/// `waiting` state is projected on its activity, and a turn the kernel started is marked `system_prompt` in
/// the outline; an active interaction carries `asker_name` and a sub-agent's card is shown in its top
/// parent's panel whoever holds it; `PeekAgentTranscript` lists an agent's latest transcript rows as titles
/// (`AgentTranscriptPeek`) with a `before` cursor and `ReadAgentTranscriptEntry` reads one row by pages
/// (`AgentTranscriptEntryPage`), and a wait without a deadline gets `now + 30 min` as `deadline_ms`; an
/// unconditional idle Stop returns `NothingToStop`; encrypted relay terminal output uses CXT1 metadata and
/// raw byte segments, including replay, and Room subscriptions name their view interests; agent triggers take
/// the Workflows panel's trigger options (a schedule's cron or interval `trigger`, `overlap_policy` and
/// `max_runs`; an HTTP trigger's `route`, `methods`, `parser`, `mode`, `sync_timeout_ms`, `poll_ms` and
/// `input_schema`; `InvokeAgentTrigger` carries the parsed `input`; `ReadAgentTriggerHttpOptions` and
/// `ReadAgentTriggerReply` serve the gateways); owner room agent and card commands, including non-secret
/// cross-room answers; `SetAgentDeadline.deadline_ms` is required and nullable (extend, shorten or clear);
/// task snapshots carry no idle-wake counters; shared machine-local memory, disk and CPU resource-protection
/// settings; durable jobs,
/// job-only command admission and outcomes, placement policies, process estimates, session job feeds and
/// the owner's global offload decision; a `room_terminal` relay subscription pushes a Room terminal's output
/// (CXT1, raw bytes) from the viewer's offset, with the Room's terminals when they change, instead of one
/// `read_output` per page (docs/PROTOCOL.md, "Pushed output stream"); 1007 adds native Files interests on the
/// resource feed, including home-relayed worker invalidations; 1008 adds the person-confirmed App action card
/// (`app_confirmation` on an `app-confirm-*` interaction, with the App's own preview as its protected browser
/// `view`), and a `state_wait` that ended without a change answers only `revision` and `unchanged: true`;
/// 1011 adds `queued_agent_messages` to a session: the messages other agents queued for an agent's next turn,
/// which the person cancels or sends with `CancelQueuedPrompt` / `SteerQueuedPrompt` on their
/// `agent-message-<n>` id; a viewer's subscriptions on one lane share one `heartbeat` per interval, a
/// subscription whose kernel task ended alone says so (`subscription_ended`), and a Browser reply carries a
/// mirror packet's deflated body, whole resources and a screenshot's picture as raw bytes (`CXT1`) instead of
/// base64 text; a `mirror_next` credit lists the fonts the viewer already holds (`known_fonts`); a directory
/// entry lists what a link points to (`target_kind` on a `KernelDirectoryEntry`); a card's browser region
/// carries an optional `done_text`: the text whose appearance in the watched element closes the card; the
/// owner's App accounts (`GrantAppAccount`, `RevokeAppAccount`, `ListAppAccounts` → `AppAccounts`) for the
/// credentialed network destinations a signed manifest declares; the App-managed event routes
/// (`SetAppInboxRoutePaused`, `PauseAppAutomation`, `AppInboxRouteSummary.paused`,
/// `AppConnectionSummary.event_routing`) and the `eventRouting` manifest capability; the
/// backend-supplied `AppConfirmationFrame.preview` rows; the owner's machine capability lists the service's
/// `offers` (`MachineOption`) and an acquire names the chosen `class_id` and `region`; a waiting agent lists
/// every event it would wake on (`liveness.waiting_events`), `wait.long_wait_notified` goes with the
/// no-progress notice, and an agent's own question to the owner is marked (`owner_action: "question"`, a
/// reply-box decision); a running agent's profile and config change takes effect mid-turn (`applies` on
/// `AgentProfileUpdated`/`AgentConfigUpdated`, `reason` on both requests, `self_settings` and `usage_limit`
/// on `UpdateAgentConfig`, `AgentInstance.self_settings` and `.usage_limit_stop`) and the user config key
/// `agents.usage_limit_resume` is added (docs/PROTOCOL.md, "Settings change while a turn runs, and a usage
/// limit"); the Room list has its own wire names (`GetRoomListSnapshot` → `RoomListSnapshot`,
/// `ListRoomListSessions` → `RoomListSessionsListed`, scope `room_list`, events `room_list_changed` /
/// `room_list_rows_changed`, command catalog surface `room_list`) and the old full-inventory request is removed;
/// every workflow has a `responsible` (and a `responsible_notice`), numbers its runs and gives each run an
/// `outcome` and an `attention` flag; `SetWorkflowResponsible` and `ClearWorkflowRunAttention` change them;
/// 1012 adds the person's Inbox (`GetPersonInbox` → `PersonInbox`, the `person_inbox` kernel resource): every
/// waiting card of the owner's Rooms and the notices their agents send with `chariox.notify_person`, read,
/// snoozed and muted by the kernel (`SetInboxCardState`, `SetInboxMute`), with a card for a failed or waiting run
/// of a workflow the person answers for and a flag for a subscription that stopped delivering; it lists the
/// person's subscriptions (`ListNotificationSubscriptions` → `NotificationSubscriptions`, with the workflows the
/// person answers for), pauses, moves and removes them, dry-runs them (`TestNotificationSubscription`) and reads
/// their trace (`ReadNotificationTrace`), and a source declares options a subscription picks, with `once`; a
/// watcher is a notification source (docs/PROTOCOL.md, "A watcher as a notification source"); every agent has
/// the kernel browser with no card (task `owner_action` is only `"question"`, grants carry no `prompt_id`); each
/// Browser Tab names its icon by `favicon_hash`: a `state` read carries no icon PNG, and a `state_wait` carries
/// one only when its `known_favicons` lacks the hash; `SendProviderLoginVaultEntry` →
/// `ProviderLoginVaultEntrySent`: a running API-key provider login takes a Vault entry by handle and the kernel
/// types its value into the login; an external agent's access grant answers the person's cards for them except
/// secret entry, Vault unlock, passkeys, payments and critical decisions, and `ListOwnerInteractions` lists the
/// person's open cards with why the person keeps one (`person_only`); `OwnerVault` `update` changes an
/// owner-made entry's Kind and Use; a worktree listing says whether the workspace folder is empty, and a
/// managed context copy carries several source Projects (`source_projects`); an App confirmation card carries
/// the exact input the kernel will run (`AppConfirmationFrame.input`); a queued agent message in a session
/// carries a `preview` (its first 200 characters) and `truncated` instead of the whole `prompt`, and a session
/// lists at most the next ten per agent; a provider catalog's model lists `aliases`, the other names the
/// provider's own tool accepts for it (Claude's `sonnet`), which an agent spawn, a model change and a new Room
/// resolve to the model id; an agent's notification subscription has a `mode` (`queue` or `steer`,
/// `NotificationSubscriptionChange::Mode`, the trigger's `busy_policy`), and the notification itself waits in the
/// agent's inbox while its prompt carries one line; the reply to `RespondToInteraction` is a small acknowledgement
/// (`InteractionResponded` carries `interaction_id`, `choice_id` and `outcome`, no longer the Room `session`; clients
/// read the Room from its events); `TrashKernelFiles` moves files and folders to the machine's own trash and
/// `RestoreKernelTrash` puts them back without overwriting (`KernelFilesTrashed`, `KernelTrashRestored`;
/// docs/PROTOCOL.md, "Move to Trash"); `KernelTerminal` and the `kernel_terminal` stream scope serve the kernel's own
/// terminals, a terminal summary carries its `scope` (`session_id` only for a Room's) and the `kernel_terminal_v1`
/// capability names them (docs/PROTOCOL.md, "Kernel terminals"); a job request may name a machine the agent
/// already holds (`machine`), which runs it through that machine's own kernel; Skills v2: Chariox and Project
/// skill catalogs, the Auto / Manual / Off states, packages, repository install and update, and delivery to every
/// execution place; the per-agent skill grants and the `skill` extension kind are gone; an agent's active turn has
/// the phase `thinking` while the model reasons without visible output (`awaiting_first_output` is the provider still
/// reading the context).
/// An event subscription's `like` copies the follows of an earlier live grant of the same owner.
/// `KernelAccessStatus.follows` counts the targets and notification sources followed by the grant.
/// Agent settings updates drop `self_settings` from the request and agent record.
/// Copied Project launch targets carry their source kernel and Project for Environment import.
/// Deadline refusals have an explicit reason in undelivered outcomes and sender history.
/// A cross-Room sub-agent carries its parent's Room and starter label on this kernel.
/// A requested reply has an explicit no-answer outcome when handled during independent work.
/// The machine list separates live/reconnecting machines (presence) from offline_machines.
/// Machine inventories identify the Cloud directory, and a stale reply can mark an active renewal.
/// Relay registrations and machine records include each kernel's registered local protocol.
/// `PreflightProviderAccountPortability` carries the launch's `kernelContext`, so a copy of this
/// kernel holds its Vault unlock for the export that follows.
/// 1013 allows a remote-job policy request to name the Room project with `project: true`.
/// Provider account profiles carry recovery errors and Inbox notices can offer sign-in on the target kernel.
/// 1013 moves finished Room tasks to pages and machine samples to a Machine resource. Room views
/// publish the connection count and workflow inventory alongside current activity.
/// 1013 links a folded notification outcome to its answering turn.
/// Local 1013 (relay peer 450): the mirror v2 header carries `focus_visible`, whether the page's focused element
/// matches `:focus-visible`, so a viewer draws the focus ring only where the page's browser does; absent means no ring.
/// Local 1014 (relay peer 451), the Landing 13 union: a workflow run waiting on a workspace claim names the holding run;
/// machine status carries kernel diagnostics and the machine-only job scope; the local direct grant answers
/// `LocalBrowserConnectIssued`/`LocalTerminalConnectIssued` and `LocalBrowserLeaseRenewed`/`LocalTerminalLeaseRenewed` carry
/// `expires_in_ms`, how long the grant lasts from the kernel's answer, so a client whose clock is off still renews a grant
/// its identity shortened; mirror hover moves and right clicks reach the kernel page (KernelBrowser input), and the mirror
/// v2 header carries `page_wheel`, whether the page's own script takes the wheel (a non-passive wheel listener on window,
/// document, html or body), so the viewer sends it every wheel step.
/// Machine status includes a readable relay failure reason (#1632).
/// Local 1014 (relay peer 451): opening a terminal with a `command` takes `stdin`, inline up to
/// 64 KiB or a file on the kernel, which the program reads as its standard input (docs/PROTOCOL.md, "Kernel terminals").
/// Local 1014 (relay peer 451): the owner's agents need no grant for the kernel browser, Computer or
/// App views. `UserDomainGrant`, `UserDomainNotice`, `UserDomainResource` and `UserDomainWindowAccess` are gone; the
/// `user_domain_grants_changed` snapshot carries only `cursor` and `room_computer`; browser and App view results no
/// longer carry `kernel_id`, `kernel_name`, `focused_agent_kernel_id` or `reachable_by_focused_agent`; the loader tools
/// take no arguments and `chariox.kernel_browser_share` is removed.
/// 1014 adds revision-based latest Room history outline reads.
/// Local 1015 (relay peer 452, Landing 14): a kernel issues its own client relay tokens: `RelayIssuerStatus`,
/// `ConfigureRelayIssuer` and `IssueRelayClientToken`; terminal pairing links carry a pairing-only kernel-signed token.
/// Local 1015 (relay peer 452, Landing 14): the agent pane feed. `GetPaneFeed` answers `PaneFeed`, the one kernel read model of what an
/// agent's pane shows; `ReportPaneSettings` carries the settings a provider terminal changed (docs/PROTOCOL.md 3.3.2.1).
/// Local 1015 (relay peer 452, Landing 14): the owner's limits for machines agents acquire without asking are user config keys (`agents.offload_daily_cap_micros`, the daily budget).
/// A Claude compaction is the history kind `context_compacted` (its text is the summary, empty when Claude wrote none), not a user prompt.
/// Local 1015 (relay peer 452, Landing 14): a Claude compaction is one `context_compacted` terminal output row (running, done or failed), never a user prompt.
/// Local 1015 (relay peer 452, Landing 14): `ListWorkflows` takes `include_archived`; a workflow definition
/// carries `archived_at_ms` and `WorkflowDesignOp::WorkflowArchive` archives or unarchives it.
/// Local 1015 (relay peer 452, Landing 14): an agent's kernel access request can carry a reason for the owner's card (`RequestKernelAccess.reason`).
/// Local 1015 (relay peer 452, Landing 14): a Room decision's choices and reply carry an optional `description`; Dismiss on a task
/// card hides it from the Room while the task keeps waiting, and Stop ends the task.
/// Local 1015 (relay peer 452, Landing 14): the owner's agents list the account's linked kernels and unlink one
/// (`CloudAccountKernels` `list` / `unlink` → `AccountKernelsListed` / `AccountKernelUnlinked`); a kernel's rows carry
/// `target_id`, `kernel_id`, `name`, `status` and `last_seen_at`.
/// Local 1015 (relay peer 452, Landing 14): explicit turn-end profile updates and the current/pending
/// settings read.
/// Local 1015 (relay peer 452, Landing 14): `SetProjectEnvironmentSecret` takes a `source` (a typed value, a Vault entry id, or
/// `unlink`).
/// Local 1015 (relay peer 452, Landing 14): a machine acquire request may carry `timeout_s`, the machine's hard stop in seconds;
/// the connected service stops the machine then. Absent keeps the machine until it is released.
/// Local 1015 (relay peer 452, Landing 14): file slices between kernels travel as bytes (`data_base64` lifted out of the
/// peer plaintext), and peer requests and replies are binary relay frames between kernels that offer them.
/// Local 1015 (relay peer 452, Landing 14): the owner's agents need no per-agent Room Computer switch.
/// `grant_room_computer`, `revoke_grants`, `list_grants` and `subscribe_grants` are gone, and so is the
/// `user_domain_grants_changed` snapshot; `grant_leased_computer` and `revoke_leased_computer` answer
/// `{agent_id, leased_computer}`. A person-card restart recovery starts the browser with `unless_stopped`, which an
/// explicit stop refuses.
/// Local 1015 (relay peer 452, Landing 14): the mirror v2 header carries `media_playing`, whether a mirrored video or audio element plays (muted or
/// not), so the viewer never evicts that Tab (row 486); absent means nothing plays.
/// Local 1015 (relay peer 452, Landing 14): a mirror v2 subscription may ask for `layout_delta`; its complete snapshot then
/// follows a page size change by an ordinary delta whose header carries `css_width`/`css_height`, not a layout reset.
/// Local 1015 (relay peer 452, Landing 14): `ExtensionGrant.app_grant` (the App
/// binding's lifetime and delegation) is removed.
/// Local 1015 (relay peer 452, Landing 14): an Inbox notice carries `origin` (`agent` or `kernel`): only an agent's `chariox.notify_person` is a requested
/// notification (a pane card and a badge count); the kernel's own notices are person actions that stay in the center.
/// Local 1015 (relay peer 452, Landing 14): an `AgentTreeNode` carries `liveness` (what the node waits on, and a stall), a wait names its
/// card by title (`AgentWaitKind::card`) and a timer its due time (`due_at_ms`) on `waiting_on` and `waiting_events`.
/// Local 1015 (relay peer 452, Landing 14): `KernelBrowser { op: "restart" }` restarts the user's browser (its controller process, Chrome and display) and
/// answers with the restored browser state; Tabs come back with their `opener_tab_id`. `chariox kernels restart --browser` sends it.
/// Local 1015 (relay peer unchanged): a default visible-page `display_subscribe` may ask `resize_rebind` of a kernel that
/// advertises `display_resize_rebind_v1`; the kernel keeps that subscription across a resize of the Browser window (same
/// Tab re-admitted on the new window) and its frames carry `binding_sequence`, the new window epoch.
/// Local 1017 also: a Room terminal list result carries an optional `unavailable` list naming the machines it could
/// not ask; an empty list stays off the wire.
/// Local 1016 (relay peer 453, Landing 15): `RestartKernel` restarts a kernel as a hot reload and `KernelRestarting` answers it once the
/// reload is prepared; a reload that cannot be prepared is refused with its reason and the kernel keeps running. `chariox kernels restart` sends it.
/// Local 1017 (relay peer 454, row 582): a managed install plan and the provider-account portability preflight may name
/// `{"kind":"all"}`, every login of the owner on the source kernel; the package carries the source Vault's key sealed
/// for a target with no Vault; a machine row carries the service's `reason`; `context_transfer` hands the kernel that
/// acquired a machine its transfer ticket. Capabilities `managed_context_all_providers_v1`, `agent_machine_install_v1`.
/// 1017 adds a read of the gateway receipt for a caller's original command ID: `GetGatewayCommandStatus` answers
/// `GatewayCommandStatus` (`not_run`, `running`, `ran` with the original result, `interrupted`, `expired`).
/// Local 1016 (additive, row 652): the owner view's `Publish` may carry `browser` (the viewer's delivered frames/s, path and input-to-paint
/// per Room Browser pane) and `snapshot` (one JPEG answering `snapshot_wanted`, a new count on `OwnerViewStatus`).
/// Local 1023 (relay peer 460, Landing 17): one number for the union's members; the "1017" notes above
/// (Antigravity, service tiers, row 582 managed logins, typed machine `reason`) describe its changes.
/// Local 1024: exposes App inbox backpressure overflow counters (`overflow_rejected`,
/// `last_overflow_at_ms`) on `AppInboxRouteSummary`.
/// Local 1024 (Apps v2 L18): exposes signed `window_mode` and `links` on App installation/release
/// summaries, adds `AppViewPrepareReady` / `GetAppViewOperation` and `UserAppViewsChanged.handoffs`
/// for pre-quiescence update handoff, routes `CallUserAppView` mutation admission/settlement, and
/// allows `InspectAppView` to resolve mounted `client_native` Desktop views.
/// Local 1024: Desktop App Vault field registration and owner-authenticated fill delivery on
/// `ClientAppView` (`RegisterVaultField` / `FillVaultField` -> `VaultFieldRegistered` / `VaultFieldFilled`).
/// Local 1024 (row 534/536): `AgentUsageSnapshot` carries optional `consumption`
/// (`AgentConsumptionSummary`: per-agent total & burn rate in subscription window % or credit currency + tokens/h)
/// and `ProviderUsageAccount` carries optional `summary` (`AccountUsageSummary`: aggregated account usage & burn rate).
/// Local 1024 (C0 UI actions): agents act on the person's UI. A shell tab opens a `ui_surface` relay subscription and registers on it
/// (`RegisterUiSurface` -> `UiSurfaceRegistered`, `UpdateUiState`, `AnswerUiAction`, `UnregisterUiSurface`); the kernel
/// pushes `ui_action_requested` / `ui_action_cancelled` on that subscription only. Runtime tools `chariox.ui_*`.
/// Local 1024 (person doc & assets): `SyncPersonDoc` -> `PersonDocSynced`, `person_doc` resource,
/// `ReadPersonAsset` / `WritePersonAsset` chunked transfer, `PersonDocSynced.missing`.
/// Local 1024 (relay peer unchanged, row 868): `AgentWaitKind::Declared` (a wait the agent declares on a timer) and
/// `AgentLiveness.stop_ends` (what a Stop of the agent ends besides its turn); `CancelActivePrompt.expected_stop_ends`
/// carries the Stop list the person approved; a Stop whose list changed, or that finds a turn started when it expected
/// none, cancels nothing and answers `StopScopeChanged` with the current `stop_ends` (and `active_prompt_id` of a running turn).
/// Local 1027 (the Mail stack, one number): adds generic TCP/TLS App account binding fields (`auth_kind`, `tcp_endpoints`,
/// `vault_binding_id`) on `GrantAppAccountRequest`/`AppAccountSummary`, `StandingClass::SendMessage`
/// (account-scoped standing permission), and read-only paginated `InspectAppConfirmationInput` ->
/// `AppConfirmationInputChunk` for inspecting oversized `person_confirmed` payloads before Confirm.
/// Also 1027: generic kernel-owned OAuth 2.0 PKCE flow requests (`StartAppOAuth`,
/// `GetAppOAuthStatus`) -> `AppOAuthFlow` for Vault-backed App accounts.
/// Local 1032 (Host OAuth UI option (a), peer stays 460): adds optional `present_in_session_id` and
/// `bind_on_complete` on `StartAppOAuthRequest`, `CancelAppOAuth` request, `binding_status`/`bound_account`
/// on `AppOAuthFlowSummary`, and owner-only `chariox.oauth.{start,status,cancel}` on `CallUserAppView`.
/// Local 1025: `KernelBrowserCommand::Open` may carry optional `mirror_subscribe` (answering with
/// `mirror_subscription`), and owner browser tab state carries document-bound `back_url`/`forward_url` hints.
/// Local 1040 (row 502): `KernelBrowserCommand::Mute { tab_id, generation, muted }` silences or unmutes a Tab for both
/// people and agents; tab state carries `muted`.
/// Local 1040 (row 745): owner-only `KernelBrowserCommand::SignedInSites` lists the kernel browser's cookie sites and
/// `SignOutSite { site }` clears one site's cookies and storage; results carry `sites`, `site`, `cleared_cookies`.
/// Local 1025 (row 325): `SessionHistoryOutline` carries `notices` (Room-wide notices without an agent)
/// and `SessionHistoryOutlineAgent` carries `notices` (turn-less agent notices) so Room notices survive
/// attach, reload, and pane hydration.
/// Local 1024 (direct-r2): direct WebRTC transport for CLI, kernel-to-kernel, port mapping, and relay TURN.
/// Local 1038 (row 906): ProviderCommandCatalog carries display_name, backends, and hosts_third_party_models.
/// Local 1038 (Landing 19): adds user-initiated external file handoff (`OpenAppExternalFiles` ->
/// `AppExternalFilesOpened`), owner-authenticated permanent folder grant lifecycle
/// (`ListAppFolderGrants` -> `AppFolderGrantsListed`, `GrantAppFolder` -> `AppFolderGranted`,
/// `DeclineAppFolderRequest` -> `AppFolderRequestDeclined`, `RevokeAppFolderGrant` ->
/// `AppFolderGrantRevoked`), typed `installation_id` on `RuntimeInteraction` (including
/// `app_file_pick`), and structured `folder_request` metadata on kernel-owned folder-request cards.
/// Local 1025 (additive): adds signed `capabilities.schedules` manifest declarations, `RequiredFeature::Schedules`,
/// and the guest WIT `chariox:app/schedules@1.1.0` + `event-routing.upsert-filter-rule` interfaces for packaged Apps.
/// Local 1038 (row 723): a workflow node run carries `ran_on`, the provider run that ended its turn
/// (`provider_run_id`, `provider`, `model`, `account_profile`); a node no provider run served has none.
/// Local 1038 (App trust tiers, relay peer unchanged): `ClientAppViewDescriptor.tier`, decided by the kernel from
/// the package signer: `trusted` (a Chariox publisher key; carries the approved `allowed_origins`) or `untrusted`.
/// Local 1038 (rows 1023/1024): adds `InboxCardChange::Dismiss {}` for kernel-side notice dismissal across all clients.
/// Local 1038 (row 981): acquiring without asking has one limit, the daily budget. `NoAskLimitsReading` drops
/// `classes`, `machines_at_once` and `effective_machines_at_once`; `set_limits` drops `classes`; `options` takes the
/// filters `query`, `region`, `min_vcpu`, `min_ram_gb` and `max_rate_per_minute_micros`; the user config keys
/// `agents.offload_classes` and `agents.offload_max_machines` are gone.
/// Local 1038 (Landing 19 union, relay peer stays 461): one number for the L19 shape changes above that
/// their PRs carried as 1026, 1028, 1029, 1033 and 1036.
/// Local 1040 (rows 1005-1014): the `Device` request and reply, a phone's Wi-Fi, Bluetooth, mobile
/// data, sound, screen brightness and battery controls and its address book, on the Linux services
/// its shell and apps use, and the notification source kind `device` for the events those services
/// report.
/// Local 1040: the kernel resources `device_areas` and `device_area { area }`
/// push what a settings panel shows.
/// Local 1040 (row 682): `NotificationSourceKind::KernelPresence`, the kernel's own source of presence changes of
/// its owner's kernels (`offline`, `online`, `restarted`, `relay_link_lost`, `relay_link_restored`, `degraded`,
/// `recovered`), in `ListNotificationSources`, a followed source and a `notification` event.
/// Local 1040 (row 11): `AccountKernelStatus::PendingRemoval`, optional `removed_at`/`undo_until`
/// on `AccountKernel` and `AccountKernelUnlinked`, and `AccountKernelsRequest::UndoUnlink` ->
/// `AccountKernelRemovalUndone` so agents and CLI share the 24-hour Undo window with Settings.
/// Local 1040 (row 568): atomic finished sub-agent tree deletion across Rooms (`DeleteFinishedSubagents`).
/// Local 1040 (row 989): `ListComponentUpdates { check_now }` and `SkipComponentUpdate { install_id,
/// expected_available_version }` answer `ComponentUpdates { entries }`, one row per provider CLI install
/// this kernel launches and one for this kernel itself (`chariox`); the owner's subscriptions carry
/// `component_updates_changed { entries }`. `ApplyComponentUpdate { install_id, expected_available_version }`
/// installs the release with the install's own installer: the row is `applying`, then `current` or `failed`
/// with a plain `failure`.
/// report. The kernel resources `device_areas` and `device_area { area }` push what a settings
/// panel shows.
/// Local 1040 (row 1029): `Call` requests (status, place, answer, decline, hangup, audio route, read,
/// history) for the modem of this kernel, call cards with caller and machine details, and the `calls` resource with `call_transcript` events.
/// Local 1040 (row 1029): the owner's `send_dtmf` call action and a refusal for unknown call actions.
/// Local 1040 (rows 1032/1043): `SetMachineName` -> `MachineNameSet` (the owner names the
/// computer; `RelayStatus`, `RelayMachinePresence` and `RemoteMachineRecord` carry `os_machine_name` and
/// `machine_name_chosen` beside `machine_alias`), and a gateway frame's `kernel` as a name, a list or `"all"`, answered
/// by `GatewayFanOut` with one `answered`, `not_applicable` or `failed` entry per kernel.
/// Local 1040 (rows 1029/1052): `Call` requests (status, place, answer, decline, hangup, audio route,
/// read, history, `AttachAudio`, `PushAudio`, `DetachAudio`), `CallResult::{AudioAttached, AudioAccepted}`,
/// `CallSnapshot.audio_owner`, the `incoming_call`/`call_hand_over` cards, and the `calls`/`call_audio` kernel resources.
/// Local 1040 (row 1054): adds owner-approved "unlock at kernel start"
/// for always-on machines (`VaultUnlockDuration::UnlockAtKernelStart`,
/// `SetCredentialVaultUnlockAtStart` -> `CredentialVaultUnlockAtStartUpdated`, and
/// `CharioxVaultUnlockStatus.unlock_at_start`).
/// Local 1040 (row 1030): durable external agent re-attach across
/// restarts/reboots (`RequestKernelAccessRequest.{durable, reattach_only}`,
/// `KernelAccessGrant.durable_identity_id`, `KernelAccessGrantsListed.durable_identities` /
/// `DurableKernelAccessIdentity`).
/// Local 1040 (row 1039): Messages commands, the messages resource,
/// OpenMessages notifications and incoming SMS reply approvals.
/// Local 1040 adds airplane mode and Do not disturb to Device and its watched areas.
/// Local 1040: `VaultLockCause::KernelRestarted` (`kernel_restarted`) and cold-restart Vault lock status.
/// Local 1041 (row 1156): adds privacy-safe `LockState.notifications` (`LockNotificationSummary`
/// counts without content while locked) and allows emergency calls, incoming calls and read-only
/// status bar areas over the device lock screen.
/// Local 1041 (row 1164): adds grouped `LocalDaemonRequest::Store(StoreRequest)` ->
/// `LocalDaemonResponse::Store { result: StoreResponse }` (`list`, `get`, `install`) for
/// browsing and installing signed Chariox Store Apps (with roomless owner approval support).
/// Local 1041 (row 1134, relay peer unchanged): `Assistants { action }` -> `Assistants { result }` (list, create,
/// ensure_default, set_default, rename, delete; `docs/ASSISTANTS.md`) and `RoomListSnapshot.assistants`.
/// Local 1041 (row 1053): agent calls on a live voice (`CallVoiceMode::Duplex`, `CallAudit.voice_fallback`,
/// `CallAudit.voice_timing`), the person's live voice setting (`VoiceStatus.live_voice`, `VoiceCommand::SetLiveVoice`),
/// `CallAgentChoice` without its own voice fields, and `VoiceCapabilityProvider.vault_key` in place of
/// `agent_provider_id`.
/// Local 1041 (row 1163): Apps may omit `ui` for headless/background packages; `AppReleaseSummary`
/// and `AppInstallationSummary` carry `has_view: bool` so launchers omit viewless Apps while Settings > Apps keeps them.
/// Local 1041 (row 570): optional `billed_cost` (`MachineBilledCost`) on `ControlPlaneResponse::Machine` and `ControlPlaneMachineRow`.
/// Local 1041 (row 413): `SkillsV2` adds paged `native_details_batch` to read native
/// skill details for a Project (and/or focused agent) in one request instead of one per skill.
/// Local 1041 (row 844, relay peer unchanged): adds `WorkflowRegistrySource` (`entry_name`, `version`,
/// `source_scope`, `source_sha256`, `definition_sha256`) as optional `registry_source` on
/// `WorkflowDefinition`, `WorkflowRun`, and `RoomWorkflowRunSummary`, plus optional `version` on
/// `WorkflowRegistryEntryMetadata`.
/// Local 1041 (row 819, peer 464): adds `CoverKernelAccessJob` -> `KernelAccessJobCovered` and
/// `KernelAccessGrant.covered_jobs` so an approved agent can cover a scheduled job it set up
/// (launchd, cron, systemd timer) with a mode-0600 file bound to its grant or reach identity.
/// Local 1041 (row 509, relay peer 464): `KernelAccessStatus.kernels` lists the kernels (this kernel and
/// gateway-reachable owner/paired/managed kernels) already covered by an active grant or owner-agent reach,
/// with why each is covered; absent when access is not granted. `RequestKernelAccess` naming an already-covered
/// kernel returns `kernel_access_already_granted` without raising a card.
/// Local 1041 (row 239): the owner's jobs on the agents' job driver, `RunCommand` `JobRun`, `JobList` and `JobShow`
/// answered by `JobStarted`, `JobsListed` and `JobShown` (`chariox jobs run|list|show`).
/// Local 1041 (row 1225): Notification Center for all machines: structured `origin` (`origin_kind`,
/// label, `app_id`, `item_target`) and kernel-computed `delivery` (`banner_and_sound` / `center_only`)
/// on `PersonInboxCard`, durable `seen_at_ms` + `InboxCardChange::Seen` (24h seen / 7d unseen expiry),
/// `SetAppNotificationRule` + `PersonInbox.app_rules` (Phone/Messages banner, Mail/other Apps center only),
/// `PersonInboxNoticeAction::{OpenPhone, OpenApp}`, `CallCommand::MarkMissedSeen`, and `CallServiceStatus.missed_count`.
/// Local 1041 (row 1223, relay peer 464): `NotificationSourceKind::PersonCards`, the kernel's source of the cards
/// that need the person (`opened`, `answered`, `withdrawn`, `expired`; the card named, never its text), followed by
/// outside agents (`SubscribeEvents{sources}`) and the owner's agents and workflows on any of the owner's kernels.
/// Local 1041 (row 1144): headless archived Rooms. `ListArchivedSessions` -> `ArchivedSessionsListed`,
/// `RestoreSession` -> `SessionRestored`, and the `archived_rooms` kernel resource list and restore
/// the caller's ended Rooms outside archived Projects.
/// Local 1041 (row 845, relay peer 464): cross-machine room workflow start via relay peer request.
/// Local 1041 (row 1145): Contacts extensions (`CONTACTS_LIST_LIMIT_MAX` raised to 2000, `list` pagination
/// `offset`/`next_offset`, `favorite`/`is_me`/`photo_data_url`/`organization` on contacts, and vCard
/// 2.1/3.0/4.0 `preview_import`, `import_vcard`, `undo_import`, `export_vcard`).
/// Local 1041 (row 871): Room Browser tab ownership (`owner_room_id` on tabs, `owner_scope` on `StateWait`,
/// expanded `Room`-scoped browser commands) and `DisplaySubscribe.focused` + `DisplayFocus` for CPU-bound fallback.
/// Local 1041 (row 1064, peer 464): `VaultUseBinding.extra_targets`, `VaultUseTarget::HttpHeader`, and `OwnerVaultRequest::{AddUse, RemoveUse}`.
/// Local 1041 (row 1172, peer 464): generic plain-folder synchronization between paired
/// machines of one owner (`CreateFolderSync`, `ListFolderSyncs`, `GetFolderSyncStatus`,
/// `SetFolderSyncPaused`, `RemoveFolderSync`) and the `folder_syncs` live kernel resource.
/// Local 1041 (row 526, relay peer unchanged): adds optional `ExecOutcome::TimedOut.phase`
/// (`admission_wait`, `spawning`, `running`, `output_drain`, `cleanup`) on `RunCommand` `exec_output`.
/// Local 1041 (row 788): `InteractionOutcome` adds `dismissed` for waiting-card dismissal (card hidden while
/// the agent keeps waiting), and waiting Question cards use choice id `dismiss` for Dismiss instead of `cancel`.
/// Local 1041 (row 1226): kind-only lock-screen cards (`LockState.cards`, `LockScreenCard`,
/// `LockScreenCardKind`) beside the row 1156 counts, and `LockState.do_not_disturb`.
/// Local 1041 (row 507, peer 464): `Machine login` Vault Kind (`VaultUseTarget::MachineLogin { kernel_id }`) for privileged sudo on its machine.
/// Local 1041 (row 1312): optional `unavailable_peers` (`ProviderAccountCopyUnavailablePeer`) on `ProviderAccountCopyOffers`.
/// Local 1041 (row 1246, relay peer unchanged): dictation `set_languages {languages, auto_detect}` replaces
/// `set_language`, and status reports `languages`, `auto_detect` and `languages_chosen`.
/// Local 1041 (row 1399): `PowerState.not_charging_reason` (`NotChargingReason`) explaining why a plugged-in battery is not charging.
/// Local 1042 (row 1473, relay peer unchanged): the first time an App asks to message one of the person's
/// agents, a person-only `app_agent_prompt` card (Allow once / Always / Deny); `agents.prompt` answers
/// `{promptId: null, awaiting: "person"}` while it is open. `ListAppAgentPermissions` and
/// `RevokeAppAgentPermission` -> `AppAgentPermissions` list and end the kept answers (`AppAgentPermissionSummary`).
/// Local 1042 (row 1439): machine-local owner UI continuity state (`ReadLocalUiState` -> `LocalUiStateSnapshot`,
/// `SaveLocalUiState` -> `LocalUiStateSaved`) carrying Desk order/selection and unsent composer drafts across origins.
/// Local 1051 (L22 union, Relay peer 469): consolidates L22 protocol additions above L21.1 (1042):
/// - o#2918 (MH-4): sealed screen offer WebRTC grant without relay (originally 1045 / peer 466-468).
/// - o#2371 (row 1256): `HideSubAgents` -> `SubAgentsHidden`, `AgentTreeNode.hidden`, optional `attachment_id` on `CancelAgentWake` / `CancelAgentWait`.
/// - o#2566 (row 1291): `CreateSessionRequest.no_default_agent` and optional `SessionCreated.agent`.
/// - o#2691 (row 1141): `ApproveRemoteMachineRequest.forgotten_only` for local and gateway-forwarded `machines undo_forget`.
/// - o#2749: Settings default remote-job policy (`SettingsDefaultRemoteJobPolicy`).
/// - o#2784: `machines.status` `request_id` lookup on `MachineAcquisitionRequest::Status`.
/// - o#2872 (row 1386): optional non-PII `LockScreenCard.origin_label`.
/// - o#2225 (row 303): optional `KernelProcessHealthSnapshot.cpu` (`KernelCpuAttributionSnapshot`, originally 1048).
/// - o#2245 (row 834): optional `MachineOption.architecture` and `MachineAcquisitionRequest::Options.architecture` filter (originally 1049; >=1049 satisfies Cloud gate).
/// - o#2524 (row 1281): versioned read-only `CallServiceStatus.default_system_prompt` (`CallDefaultSystemPrompt`, originally 1050).
/// - o#2570 (row 1425): `CallCommand::HandToAgent` for mid-call person-to-call-agent handoff.
/// - o#2599 (row 1437): separate ringer volume control (`SoundTarget::Ringer` and optional `SoundState.ringer: RingerState`).
/// - o#2611 (row 1446): Location status, machine and shared agent switches, current fix and run log.
/// - o#2908 (row 1247): `ListInboxCards` -> `InboxCards`, the Inbox as the Notification Center lists it.
/// - o#3152/o#3145 (rows 883/908): C1 Shell UI catalogue (156 actions; `app.open` takes any built-in app, service or installed App).
/// - o#3515 (row 1449): optional `continued` on the mirror v2 `children` op (a later part of the first build).
/// - o#3533 (row 1503): the user config key `browser.h264` (`CharioxUserConfig.browser`), whether Browser and screen video may be H.264.
/// - row 1363 (1067, relay peer unchanged): `KernelBrowserCommand::DisplayFilm` puts a page region's video below the page on this device's own screen (capability `display_film_v1`).
///
/// Local 1057 (row 1419): `Store { action: progress }` -> `progress`, the running Store installs with measured bytes and steps.
/// Local 1053 (row 1325, relay peer unchanged): `StartAppOAuth` and `chariox.oauth.start` take only `sign_in`, `account`
/// and `email`; provider, scopes and servers come from the App's signed `capabilities.signIn`, and the kernel names the
/// Vault entry. `provider_id`, `vault_credential_id`, `scopes`, `tcp_endpoints`, `login_hint` and `bind_on_complete` are gone.
/// Local 1064 (row 1762, relay peer unchanged): `CameraCommand::UndoDelete` -> `CameraResult::Restored`; `deleted` (`CameraDeletedItem`) on
/// `CameraState` and `CameraResult::Gallery`. A deleted photo or video can be brought back for a day.
/// Local 1080 (row 1596): optional `ProviderAccountProfile.preferred_login_method`, the sign-in method a client offers first.
/// Local 1092 (row 2007, relay peer unchanged): the opt-in `child_splice` on `mirror_subscribe`: a changed long list of children
/// travels as the changed stretch (`splice` on the mirror v2 `children` op) instead of whole.
/// Local 1078 (row 1523, relay peer unchanged): optional `resume_surface_id` on `RegisterUiSurface`: a page whose link
/// dropped takes its UI surface and the open calls over on its new link.
/// Local 1058 (row 1628 / tracker #388, relay peer unchanged): `ApproveCloudRelayLogin` -> `CloudRelayLoginApproved`,
/// `ListCloudRelayLoginApprovals` -> `CloudRelayLoginApprovalsListed` (`CloudRelayLoginApproval`), and optional
/// `approved_by` on `PairedClientRecord`, `TerminalRecord`, and `GatewayKernel` so Assistant approvals name their origin.
/// Local 1090 (row 1710, relay peer unchanged): lasting instructions of one agent, `instructions` on
/// `UpdateAgentConfig`, `SpawnAgent` and each `SpawnAgents` item, and `AgentSettings.instructions`
/// (`AgentInstructions`: the text, when it changed and by whom).
/// Local 1070 (row 1855, relay peer unchanged): a visitor of an agent's HTTP trigger sees their own requests and
/// the answers to them. `OpenAgentTriggerVisitor` -> `AgentTriggerVisitorOpened`, `visitor` on `InvokeAgentTrigger`,
/// `ReadAgentTriggerReply` and `ResendTriggerDelivery`, `AgentTriggerTranscript {page}`, `ReadAgentTriggerPicture`
/// and the reply `answered_elsewhere`; a stored trigger no longer lists `recent_firings`.
/// Local 1073 (row 1764, relay peer unchanged): `LockState.sound` (`LockScreenSound`), what an App plays on this device,
/// and `LockCommand::{PauseSound, ResumeSound}` from its own screen, also while locked.
/// Local 1079 (row 1860, relay peer unchanged): every visitor of a trigger's page has an agent of their own.
/// `ReadAgentVisitorAccess` -> `AgentVisitorAccessRead {refused}`, the invocation `visitors_refused`,
/// `takes_visitors` on the visitor's page and `new_conversation` on its turns.
/// Local 1054 (issue 467): `SetAppAgentPermission` -> `AppAgentPermissions`, the person's answer
/// (`always` / `deny`) about an App messaging an agent, given while they choose the agent for the App;
/// `machine` names the other machine an agent is on (relay peer 475 carries the App's message there).
/// Local 1052 (row 1482, relay peer unchanged): one contact store per person. `PersonContacts` -> `PersonContacts` and the
/// `person_contacts` resource.
///
/// Local 1066 (row 1801, relay peer unchanged): why the call agent cannot take a call and the settings page that
/// helps: optional `CallCard.agent_unavailable` and `CallAgentState::Unavailable.remedy` (`CallAgentRemedy`).
/// `HandToAgent` and an agent's `Answer` are refused while the call takes away the phone's internet.
/// Local 1063 (row 1769, relay peer 477): an App's release says in groups what its actions do and the person
/// sets Allow, Ask or Off per group: `ListAppAgentRules` and `SetAppAgentRule` -> `AppAgentRules`,
/// `AppInstallationSummary.agent_groups`, `AppConfirmationFrame.group_name` and `.labels`. They replace the
/// standing permissions (`GrantAppStanding`, `RevokeAppStanding`, `ListAppStanding`).
///
/// Local 1086 (row 1867): optional `AppInstallationsListed.builtin_apps_missing`, one sentence about built-in Apps this
/// start could not add.
/// Local 1091 (row 1997, relay peer unchanged): the owner chooses what visitors' agents may use beyond reading the
/// shared folder. `visitor_access` of an HTTP trigger's `source` names what this kernel offers (`change_files`), all
/// off at first; `UpdateAgentTriggerRequest.visitor_access` changes the names it carries.
/// Local 1068 (row 1827, relay peer unchanged): battery saving of a machine with a battery: `PowerCommand::SetBatterySaving`,
/// optional `PowerState.battery_saving`, and `PersonInboxNoticeAction::TurnOnBatterySaving` on the question at 20 percent.
/// Local 1094 (row 2135, relay peer unchanged): optional `WorkflowFailureEvent.cause` (`room_ended`), so that a client can
/// tell a run that stopped because its Room ended from any other stopped run.
/// Local 1069 (row 1715, peer 470): `NativeProviderServer` (peer `leased_native_provider_server`), what OpenCode's own
/// window asks of the server of its agent; the kernel that runs the server adds the password.
/// Local 1094 (row 2155, relay peer unchanged): `SlicesListed.starts` (`SliceStartProgress`): the step, the running time and
/// the current work of each slice the machine is starting; `SliceLogs` also carries the `build-image` log.
/// Local 1075 (row 1936, relay peer unchanged): an agent gets the words of a call only when the person asked for them,
/// and none while the phone is locked. Optional `OnBehalfOf.person_asked`, sent only with a `Call` or Inbox request
/// to a kernel that advertises `person_asked_v1`; refusals `call_text_locked`, `call_text_not_asked` and, for an agent
/// outside Chariox, `call_text_only_in_chariox`.
/// Local 1077 (row 1802, relay peer unchanged): the person deletes one ended call: `CallCommand::Delete`,
/// `CallResult::Deleted` and `CallServiceStatus.deleted_calls`. An agent may when the person asked in its turn; else
/// `call_delete_not_asked`, `call_text_locked` or, for an agent outside Chariox, `call_delete_only_in_chariox`.
/// Local 1081 (row 1802, relay peer unchanged): the words of a call are kept locked and read only while the person's
/// Vault is open: optional `CallSnapshot.text_locked` (`CallTextLock`) and `CallServiceStatus.texts_locked`.
/// Row 1968, in the same number: a text message is locked the same way once it was read or sent; optional
/// `text_locked` on `SmsMessageRecord` and `SmsThreadSummary`, whose `body` and `last_message_preview` are then empty.
/// Local 1088 (row 1449, relay peer unchanged): `layers_included` in a region's display answer, its pixels are cut out of the screen.
/// Local 1083 (row 1449, relay peer unchanged): the mirror v2 op `gutter`, the measured room of a document's own scrollbar.
/// Local 1060 (row 1409, relay peer unchanged): recording and managing the owner's voice print in Voice settings.
/// Local 1065 (row 1409, relay peer unchanged): talking to an agent on the locked phone (`LockCommand::{TalkTo, SetTalkWhileLocked}`, `LockState.talk_while_locked`, `LockTalkAgent`, `LockTalk.{agent, answer}`, and `LockTalkState::{Thinking, Answering, Answered, WaitsForUnlock, NoAgent, TurnedOff}`).
/// Local 1071 (row 1409, relay peer unchanged): check the owner's voice before answering on the locked phone.
/// Local 1082 (row 1974, relay peer unchanged): offer a phone a better dictation model beside the small one.
///
/// Local 1052 (row 1868): `MachineAcquisitionRequest::Acquire` and `ControlPlaneRequest::Acquire` name the `logins` an ordered
/// machine gets; without them no login is copied. `Acquired` repeats them. The selection `{"kind":"all"}` of 1017 and its
/// capability `managed_context_all_providers_v1` are gone.
/// Local 1099 (row 2204): the shell UI catalogue's `room.job` no longer takes `run_remotely`; ordering a paid machine for a
/// waiting command is the person's click (`machine.acquire`, person-only). A tab registers only with a kernel that holds its catalogue.
/// Local 1084 (row 1926): `DeviceCommand::SignIns` signs in the person's other devices from the phone's own screen, and
/// `InboxCardChange::SignOut` with the notice action `sign_out_device` signs one out from its Inbox card.
/// - Local 1085 (row 1900, relay peer unchanged): `AccountJoin` (`look`, `approve`, `check`, `join`) -> `AccountJoin { view }`
///   brings what several accounts of one person made on this kernel together, after an approval by each of them.
///
/// Local 1100 (row 2214, relay peer unchanged): CallPolicy drops outbound_requires_confirmation and outbound_allowed_numbers.
/// Local 1101 (row 2350, relay peer unchanged): AppInstallationSummary adds `needs_update`, and AppRequestErrorCode adds `app_update_required` for installed Apps on an older App contract.
/// Local 1102 (row 2406, relay peer unchanged): MirrorNext adds optional `materialize` to flush scroll-gated mirror2 backfills on demand.
/// Local 1103 (row 1409, relay peer unchanged): opt-in "Hey phone" wake word while locked (`LockCommand::SetHeyPhoneWhileLocked`, `LockState.hey_phone_while_locked`, `LockState.hey_phone_status`).
/// Local 1104 (rows 2215/2518, relay peer unchanged): separate Talk live voice (`VoiceStatus.talk_live_voice`, `VoiceCommand::SetTalkLiveVoice`) and open both `SetLiveVoice` and `SetTalkLiveVoice` to the owner's agents.
/// Local 1106 (row 2174, relay peer 482): `RuntimeNoticeKind`
/// (`notice_kind`: `status` | `error` | `internal`) on `SessionHistoryEntry`, `RuntimeNoticeRecord`, and
/// `RelayProjectedNotice`, plus `SessionHistoryNoticeReason::{SteerUnconfirmed, PromptUnconfirmed}` so
/// clients render notices without text regexes.
/// Local 1109 (rows 2240, 2432, 2498, relay peer unchanged): `VoiceConversationState::Reconnecting` emitted while Talk reconnects across outages.
/// Local 1110 (row 2507, relay peer unchanged): LockState.talk_to exposes the persisted target agent for this device's own unlocked screen so Home bar, Talk and double press keep the chosen assistant across kernel and page restarts.
/// Local 1114 (row 2542, relay peer unchanged): `CallSnapshot` adds optional typed `end_cause` (`CallEndCause`: `busy`, `declined`, `busy_or_refused`, `no_answer`, `credit_or_barred`, `network`).
/// Local 1115 (row 2409, relay peer 483): `RuntimeInteraction.file_request` and `RespondToInteractionRequest.files` let agents ask the person for files on a Question card.
/// Local 1116 (row 2426, relay peer unchanged) removes the obsolete Room App Tab open request and reply.
/// Local 1117 (row 2534, relay peer unchanged): `SmsDeliveryState::Uncertain` for an outbound SMS handed to the modem whose outcome is not confirmed yet.
/// Local 1124 (row 2942 + row 2725, relay peer 486): optional kernel and name on LockTalkAgent, remote speech outcomes; `AgentWaitKind::SubAgent` (`"sub_agent"`) distinguishes sub-agent waits by kind so the agent pane's Waiting row shows only tasks.
/// Local 1135 (row 3011, relay peer unchanged): optional `prefetch` on `KernelBrowserCommand::MirrorSubscribe` and `DisplaySubscribe` so background prewarming never loads or mirrors a postponed tab while visible subscribes resume it without stealing foreground.
/// Local 1136 (Build 5 local trial; row 2989, relay peer 493): site sign-in Vault entries (`VaultValueKind::SiteLogin`), sign-in card username field (`RuntimeInteractionCustomChoice.username`, `RespondToInteractionRequest.username`), `OwnerVaultResult::Revealed.username`, `CredentialHandleMetadataView.has_username`, and browser username filling (`RemoteCredentialSecretInjection::BrowserUsername`).
/// Local 1137 (relay peer unchanged): `ProviderCommandCatalog` adds `login_methods` (`value`, `label`, `vault_origin`, `only_when_preferred`) and `reports_usage_meters` so clients render sign-in options and account usage status from the kernel's provider table.
/// Local 1134 (row 2739, relay peer unchanged): `AssistantsRequest::ClearDefault` (`after_ms`, `sync_cleared_at_ms`), `after_ms` on `Create`/`EnsureDefault`/`SetDefault`, `AssistantsResult::DefaultCleared`, and `default_cleared_at_ms` on `Listed` & `RoomListSnapshot`.
/// Local 1138 (Build 6 local trial; relay peer 494): joins Build 5 + local 1137 (provider table login_methods/reports_usage_meters) + row 2739 (durable ClearDefault) + peer 494 (row 3025 PeerAgentSubscribed.alias).
/// Local 1144 (row 2924, relay peer unchanged): adds `prompt.hide` to the compiled shell UI catalogue so agents can hide and show the desktop prompt area.
/// Local 1156 (row 3019, relay peer unchanged): adds deterministic step `proof_checks` on `WorkflowNodeDefinition`/`WorkflowDesignNode`/`WorkflowDesignNodePatch`, `proof_check_state` on `WorkflowNodeRun`, and `WorkflowFailureKind::ProofCheckFailed`.
/// Local 1157 (row 3019 part 2, relay peer unchanged): adds `WorkflowProofCheckKind::Command` (confined `argv`, live step-agent rights, process-group timeout termination, secret-redacted truncated output).
pub const LOCAL_DAEMON_PROTOCOL_VERSION: u32 = 1157;
