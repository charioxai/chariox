// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MD-2/MD-3: routing and focused-agent MCP adapter for the host service.
use super::*;
use crate::local::KernelBrowserCommand;
use crate::runtime::kernel_browser_features as features;
use crate::transport::room_shared_display::RoomDisplayCommand;
use crate::transport::runtime_tools::{RuntimeToolResult, RuntimeToolSpec};

/// MD-3: no serde impl. Display owns the serialized protocol adapter/version.
pub(crate) enum KernelBrowserDisplayRequest {
    Capture {
        tab_id: String,
        generation: u64,
    },
    CaptureRegion {
        tab_id: String,
        generation: u64,
        frame_width: u32,
        frame_height: u32,
    },
    Input {
        binding: crate::runtime::kernel_browser_host::KernelBrowserDocumentBinding,
        input: crate::local::KernelBrowserInput,
    },
    RegionInput {
        binding: crate::runtime::kernel_browser_host::KernelBrowserDocumentBinding,
        binding_id: String,
        sequence: u64,
        input: crate::local::KernelBrowserInput,
    },
    Takeover {
        tab_id: String,
        generation: u64,
    },
    Release {
        tab_id: String,
        generation: u64,
    },
    Actors,
    // MD-DISPLAY-04: codec adapters on the same protected capture/subscribe seam.
    NegotiatedSubscribe {
        tab_id: String,
        generation: u64,
        target: Option<crate::local::KernelBrowserDisplayTarget>,
        codecs: Vec<String>,
        bitrate: u32,
        device_scale_factor: u32,
        initial_push: bool,
        tab_display: bool,
        viewer_density_stills: bool,
        resize_rebind: bool,
        focused: Option<bool>,
    },
    EncodedCapture {
        subscription_id: String,
        generation: u64,
        after_sequence: u64,
        /// MP-08/MP-10: set only by the kernel push pump.
        push: Option<KernelBrowserPushCredit>,
    },
    Attach {
        subscription_id: String,
        generation: u64,
    },
    Suspend {
        subscription_id: String,
        generation: u64,
    },
    /// `watch` is the kernel pump's pause of an unwatched display; a client's own park is cleared by the Tab's commit.
    Park {
        subscription_id: String,
        generation: u64,
        parked: bool,
        watch: bool,
    },
    /// Row 1363: the phone's own page puts this region's film below its hole (`spot`), or takes its pictures back.
    Film {
        subscription_id: String,
        generation: u64,
        spot: Option<crate::local::KernelBrowserFilmSpot>,
    },
    /// Row 871: updates whether a watched Browser display's view is focused for CPU-bound fallback.
    Focus {
        subscription_id: String,
        generation: u64,
        focused: bool,
    },
    Resume {
        subscription_id: String,
        generation: u64,
    },
}

/// MP-08/MP-10: a kernel push-pump credit. `reset` retires the stream's
/// reference chain (lost frame or lifted gate); `congested` reports a closed
/// ACK gate to the motion bitrate budget.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct KernelBrowserPushCredit {
    pub(crate) reset: bool,
    pub(crate) congested: bool,
}

const LOADER: &str = "chariox.load_kernel_browser";
pub(super) const PASTE: &str = "chariox.kernel_browser_paste_secret";
const BROWSER: &str = "chariox.kernel_browser";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BrowserToolArguments {
    command: KernelBrowserCommand,
    #[serde(default)]
    document_id: Option<String>,
}
fn browser_tool_params(arguments: serde_json::Value) -> Result<serde_json::Value, DaemonError> {
    if arguments["command"]["op"] == "find" {
        return super::kernel_browser_find::params(arguments);
    }
    if arguments["command"]["input"]["kind"] == "upload" {
        return super::kernel_browser_upload::params(arguments);
    }
    if super::kernel_browser_tool_ops::handles(&arguments) {
        return super::kernel_browser_tool_ops::params(arguments);
    }
    let request: BrowserToolArguments = serde_json::from_value(arguments)
        .map_err(|error| host_error(super::kernel_browser_command_error::public_reason(&error)))?;
    if matches!(
        &request.command,
        KernelBrowserCommand::PasteSecret { .. }
            | KernelBrowserCommand::GrantLeasedComputer { .. }
            | KernelBrowserCommand::RevokeLeasedComputer { .. }
            | KernelBrowserCommand::MirrorSubscribe { .. }
            | KernelBrowserCommand::MirrorNext { .. }
            | KernelBrowserCommand::MirrorClose { .. }
            | KernelBrowserCommand::MirrorInput { .. }
            | KernelBrowserCommand::DisplayCapture { .. }
            | KernelBrowserCommand::DisplaySubscribe { .. }
            | KernelBrowserCommand::DisplayNext { .. }
            | KernelBrowserCommand::DisplaySuspend { .. }
            | KernelBrowserCommand::DisplayResume { .. }
            | KernelBrowserCommand::DisplayPark { .. }
            | KernelBrowserCommand::DisplayFilm { .. }
            | KernelBrowserCommand::DisplayFocus { .. }
            | KernelBrowserCommand::DisplayAck { .. }
            | KernelBrowserCommand::DisplayInput { .. }
            | KernelBrowserCommand::DisplayTakeover { .. }
            | KernelBrowserCommand::DisplayRelease { .. }
            | KernelBrowserCommand::DisplayActors
            | KernelBrowserCommand::ShowTab { .. }
            | KernelBrowserCommand::SignedInSites
            | KernelBrowserCommand::SignOutSite { .. }
            | KernelBrowserCommand::Computer { .. }
    ) {
        return Err(host_error(
            "MD-DISPLAY: terminal display adapter required".into(),
        ));
    }
    if matches!(&request.command, KernelBrowserCommand::Unsubscribe { .. }) {
        return Err(host_error(
            "MD-3: agents read the browser with state, snapshot and screenshot; a live stream is for a person watching".into(),
        ));
    }
    let input = matches!(&request.command, KernelBrowserCommand::Input { .. });
    if input
        && request
            .document_id
            .as_ref()
            .is_none_or(|id| id.is_empty() || id.len() > 256)
    {
        return Err(host_error(
            "MD-3: input needs the top-level document_id argument, next to command and not inside it: pass the document_id of the latest tab, snapshot or screenshot result. Browser access is still held".into(),
        ));
    }
    let mut params = serde_json::to_value(request.command)
        .map_err(|_| host_error("MD-3: invalid command".into()))?;
    if input {
        params["document_id"] = serde_json::json!(request.document_id);
    }
    params["focused_agent"] = serde_json::json!(true);
    Ok(params)
}

impl KernelBrowserDisplayRequest {
    /// The Room display command this request becomes when its subscription is a Room display.
    fn room_control(&self) -> Option<(&String, u64, RoomDisplayCommand)> {
        match self {
            KernelBrowserDisplayRequest::Attach {
                subscription_id,
                generation,
            } => Some((subscription_id, *generation, RoomDisplayCommand::Attach {})),
            KernelBrowserDisplayRequest::Suspend {
                subscription_id,
                generation,
            } => Some((subscription_id, *generation, RoomDisplayCommand::Suspend {})),
            KernelBrowserDisplayRequest::Resume {
                subscription_id,
                generation,
            } => Some((subscription_id, *generation, RoomDisplayCommand::Resume {})),
            // A parked Room display captures nothing: the worker pauses its desktop source and renews the leases and
            // producer binding that would otherwise expire after 60 s.
            KernelBrowserDisplayRequest::Park {
                subscription_id,
                generation,
                parked: true,
                ..
            } => Some((subscription_id, *generation, RoomDisplayCommand::Park {})),
            _ => None,
        }
    }
}

impl KernelRuntimeState {
    #[cfg(test)]
    pub(crate) fn kernel_browser_profile_root(&self, user: &str) -> std::path::PathBuf {
        self.owned.kernel_browser_host.profile_root(user)
    }

    /// Row 1547: stop running browsers on local Cloud sign-out while keeping the person's
    /// website sign-ins on disk.
    pub(crate) async fn stop_kernel_browser_for_sign_out(&self) -> Result<(), DaemonError> {
        let host = self.owned.kernel_browser_host.clone();
        let retired = tokio::task::spawn_blocking(move || host.retire_browsers_for_sign_out())
            .await
            .unwrap_or_else(|error| {
                Err(format!(
                    "Row 1547: browser sign-out shutdown stopped: {error}"
                ))
            });
        if let Err(error) = retired {
            tracing::warn!(%error, "Row 1547: browser shutdown on sign-out reported an error");
        }
        Ok(())
    }

    /// Row 1547: align the active owner's browser profile namespace with the linked Cloud account.
    pub(crate) async fn sync_kernel_browser_cloud_owner(
        &self,
        user_id: Option<String>,
    ) -> Result<(), DaemonError> {
        let host = self.owned.kernel_browser_host.clone();
        let synced = tokio::task::spawn_blocking(move || host.sync_cloud_owner(user_id.as_deref()))
            .await
            .unwrap_or_else(|error| {
                Err(format!("Row 1547: browser account sync stopped: {error}"))
            });
        synced.map_err(|error| {
            tracing::error!(%error, "Row 1547: failed to align browser profile for Cloud account");
            DaemonError::LocalTransport {
                operation: "align kernel browser account profile",
                message: error,
            }
        })
    }

    /// Row 61: stop the kernel's browsers and remove their profiles once `done` (what already
    /// happened, for example permanent remote removal) is final. A failure leaves `done` in place
    /// and tells the caller which browser data is still on disk.
    pub(crate) async fn purge_kernel_browser_profiles(
        &self,
        done: &str,
    ) -> Result<(), DaemonError> {
        let host = self.owned.kernel_browser_host.clone();
        let purged = tokio::task::spawn_blocking(move || host.purge_profiles())
            .await
            .unwrap_or_else(|error| {
                Err(format!("Row 61: browser profile removal stopped: {error}"))
            });
        purged.map_err(|error| {
            tracing::error!(%error, "Row 61: kernel browser profiles were not fully removed");
            DaemonError::LocalTransport {
                operation: "remove kernel browser profiles",
                message: format!(
                    "{done} Its browser data was not fully removed ({error}); delete that directory by hand."
                ),
            }
        })
    }

    pub(crate) async fn kernel_browser_terminal_request(
        &self,
        caller: &crate::runtime::command::KernelCommand,
        command: KernelBrowserCommand,
    ) -> Result<serde_json::Value, DaemonError> {
        use KernelBrowserCommand as C;
        let (command, download_room) = match command {
            C::DownloadsWait {
                session_id,
                after,
                wait_ms,
            } => {
                return self
                    .room_downloads_wait(caller, &session_id, after, wait_ms)
                    .await;
            }
            C::RevealDownload {
                session_id,
                download_id,
            } => {
                return self
                    .room_download_reveal(caller, &session_id, &download_id)
                    .await;
            }
            C::Room {
                session_id,
                command,
            } => {
                if !matches!(
                    *command,
                    C::Start
                        | C::Stop
                        | C::Restart
                        | C::Open { .. }
                        | C::Navigate { .. }
                        | C::Mute { .. }
                        | C::Resize { .. }
                        | C::Snapshot { .. }
                        | C::Screenshot { .. }
                        | C::PointerCursor { .. }
                        | C::CancelDownload { .. }
                        | C::Dialog { .. }
                        | C::Input { .. }
                        | C::MirrorInput { .. }
                        | C::DisplayInput { .. }
                        | C::State
                        | C::StateWait { .. }
                        | C::ShowTab { .. }
                        | C::Close { .. }
                        | C::DisplayCapture { .. }
                        | C::DisplayTakeover { .. }
                        | C::DisplayRelease { .. }
                        | C::DisplayActors
                        | C::DisplaySubscribe { .. }
                        | C::DisplayNext { .. }
                        | C::DisplayFocus { .. }
                        | C::DisplayPark { .. }
                        | C::DisplayFilm { .. }
                        | C::DisplaySuspend { .. }
                        | C::DisplayResume { .. }
                        | C::Unsubscribe { .. }
                        | C::MirrorSubscribe { .. }
                        | C::MirrorNext { .. }
                        | C::MirrorClose { .. }
                ) {
                    return Err(host_error(
                        "Room browser scope requires a Room browser command".into(),
                    ));
                }
                self.room_downloads_owner(caller, &session_id)?;
                (*command, Some(session_id))
            }
            command => (command, None),
        };
        if let KernelBrowserCommand::SignOutSite { ref site } = command {
            validate_sign_out_site(site)?;
        }
        if let KernelBrowserCommand::PasteSecret {
            credential_id,
            tab_id,
            generation,
        } = command
        {
            return self
                .kernel_browser_terminal_paste_secret(caller, credential_id, tab_id, generation)
                .await;
        }
        if caller.is_terminal_caller() {
            if let KernelBrowserCommand::Dialog {
                ref tab_id,
                generation,
                ref document_id,
                ref dialog_id,
                action,
                ref prompt_text,
            } = command
            {
                if let Some(result) = self
                    .kernel_browser_try_answer_password_save(
                        caller,
                        &super::kernel_browser_password_save::PasswordSaveDialogRequest {
                            tab_id: tab_id.clone(),
                            generation,
                            document_id: document_id.clone(),
                            dialog_id: dialog_id.clone(),
                            action,
                            prompt_text: prompt_text.clone(),
                        },
                    )
                    .await?
                {
                    return Ok(result);
                }
            }
        }
        if let KernelBrowserCommand::Unsubscribe {
            subscription_id,
            generation,
        } = &command
        {
            if self.is_room_display(subscription_id) {
                return self
                    .room_display_control(
                        &caller.caller,
                        subscription_id,
                        *generation,
                        crate::transport::room_shared_display::RoomDisplayCommand::Close {},
                    )
                    .await;
            }
        }
        if let KernelBrowserCommand::Computer { command } = command {
            return self.kernel_computer_terminal_request(caller, command).await;
        }
        if let KernelBrowserCommand::StateWait {
            after,
            wait_ms,
            known_favicons,
            owner_scope,
        } = command
        {
            let owner_filter = match (&download_room, owner_scope) {
                (Some(_), Some(_)) => {
                    return Err(host_error(
                        "Room browser scope cannot also request person owner_scope".into(),
                    ));
                }
                (Some(room), None) => {
                    crate::runtime::kernel_browser_actors::TabOwnerFilter::Room(room.clone())
                }
                (None, Some(crate::local::KernelBrowserOwnerScope::Person)) => {
                    crate::runtime::kernel_browser_actors::TabOwnerFilter::Person
                }
                (None, None) => crate::runtime::kernel_browser_actors::TabOwnerFilter::All,
            };
            let known = super::kernel_browser_favicons::known_favicons(&known_favicons)?;
            return self
                .kernel_browser_state_wait(caller, &after, wait_ms, known, &owner_filter)
                .await;
        }
        if matches!(
            &command,
            KernelBrowserCommand::MirrorSubscribe { .. }
                | KernelBrowserCommand::MirrorNext { .. }
                | KernelBrowserCommand::MirrorClose { .. }
                | KernelBrowserCommand::MirrorInput { .. }
        ) {
            return self
                .kernel_browser_mirror_request(caller, command, download_room.as_deref())
                .await;
        }
        let request = match command {
            KernelBrowserCommand::DisplayCapture { tab_id, generation } => {
                KernelBrowserDisplayRequest::Capture { tab_id, generation }
            }
            KernelBrowserCommand::DisplaySubscribe {
                tab_id,
                generation,
                target,
                codecs,
                bitrate,
                device_scale_factor,
                initial_push,
                tab_display,
                viewer_density_stills,
                resize_rebind,
                focused,
            } => KernelBrowserDisplayRequest::NegotiatedSubscribe {
                tab_id,
                generation,
                target,
                codecs,
                bitrate,
                device_scale_factor,
                initial_push,
                tab_display,
                viewer_density_stills,
                resize_rebind,
                focused,
            },
            KernelBrowserCommand::DisplayNext {
                subscription_id,
                generation,
                after_sequence,
            } => KernelBrowserDisplayRequest::EncodedCapture {
                subscription_id,
                generation,
                after_sequence,
                push: None,
            },
            KernelBrowserCommand::DisplaySuspend {
                subscription_id,
                generation,
            } => KernelBrowserDisplayRequest::Suspend {
                subscription_id,
                generation,
            },
            KernelBrowserCommand::DisplayResume {
                subscription_id,
                generation,
            } => KernelBrowserDisplayRequest::Resume {
                subscription_id,
                generation,
            },
            KernelBrowserCommand::DisplayPark {
                subscription_id,
                generation,
                parked,
            } => KernelBrowserDisplayRequest::Park {
                subscription_id,
                generation,
                parked,
                watch: false,
            },
            KernelBrowserCommand::DisplayFilm {
                subscription_id,
                generation,
                spot,
            } => KernelBrowserDisplayRequest::Film {
                subscription_id,
                generation,
                spot,
            },
            KernelBrowserCommand::DisplayFocus {
                subscription_id,
                generation,
                focused,
            } => KernelBrowserDisplayRequest::Focus {
                subscription_id,
                generation,
                focused,
            },
            // MP-08/MP-10: acknowledgements belong to a relay display
            // subscription's push pump; no other transport owns one.
            KernelBrowserCommand::DisplayAck { .. } => {
                return Err(host_error(
                    "MP-08: display acknowledgements require a relay display subscription".into(),
                ))
            }
            KernelBrowserCommand::DisplayInput {
                tab_id,
                generation,
                document_id,
                binding_id,
                sequence,
                input,
            } => {
                let binding = crate::runtime::kernel_browser_host::KernelBrowserDocumentBinding {
                    tab_id,
                    generation,
                    document_id,
                };
                match (binding_id, sequence) {
                    (None, None) => KernelBrowserDisplayRequest::Input { binding, input },
                    (Some(binding_id), Some(sequence))
                        if !binding_id.is_empty() && binding_id.len() <= 256 && sequence > 0 =>
                    {
                        KernelBrowserDisplayRequest::RegionInput {
                            binding,
                            binding_id,
                            sequence,
                            input,
                        }
                    }
                    _ => {
                        return Err(host_error(
                            "MP-11: region input requires its binding and epoch".into(),
                        ))
                    }
                }
            }
            KernelBrowserCommand::DisplayTakeover { tab_id, generation } => {
                KernelBrowserDisplayRequest::Takeover { tab_id, generation }
            }
            KernelBrowserCommand::DisplayRelease { tab_id, generation } => {
                KernelBrowserDisplayRequest::Release { tab_id, generation }
            }
            KernelBrowserCommand::DisplayActors => KernelBrowserDisplayRequest::Actors,
            command => {
                match &command {
                    KernelBrowserCommand::GrantLeasedComputer { agent_id, target } => {
                        let (user, _) = self.kernel_browser_terminal_context(caller)?;
                        return self
                            .grant_leased_computer(&user, agent_id, target.clone())
                            .await;
                    }
                    KernelBrowserCommand::RevokeLeasedComputer { agent_id } => {
                        let (user, _) = self.kernel_browser_terminal_context(caller)?;
                        self.revoke_leased_computer(&user, agent_id).await?;
                        return Ok(
                            serde_json::json!({"agent_id": agent_id, "leased_computer": false}),
                        );
                    }
                    _ => {}
                }
                let (user, actor) = self.kernel_browser_caller_context(caller)?;
                let has_open_mirror = matches!(
                    &command,
                    KernelBrowserCommand::Open {
                        mirror_subscribe: Some(_),
                        ..
                    }
                );
                let is_screenshot = matches!(&command, KernelBrowserCommand::Screenshot { .. });
                let mut params = serde_json::to_value(command)
                    .map_err(|_| host_error("MD-2: invalid command".into()))?;
                params["observed_by"] = serde_json::json!(actor);
                if has_open_mirror {
                    if features::mirror_enabled() {
                        // VAUDIT S3 / AU-03: only the kernel names audience; typed client commands never carry one.
                        // Owner terminals see Vault fills unmasked; agents stay masked.
                        if caller.is_terminal_caller() {
                            params["mirror_subscribe"]["audience"] = serde_json::json!(
                                crate::transport::room_shared_display::RoomDisplayAudience::Owner
                            );
                        }
                    } else if let Some(obj) = params.as_object_mut() {
                        obj.remove("mirror_subscribe");
                    }
                }
                if is_screenshot && !caller.is_terminal_caller() {
                    params["_capture_protection"] = serde_json::json!(true);
                }
                if let Some(room) = &download_room {
                    params["_download_session"] = serde_json::json!(room);
                    params["_owner_scope"] = serde_json::json!({"room": room});
                }
                let admission = self
                    .owned
                    .kernel_browser_host
                    .admit_terminal(&user, caller.terminal_lifetime.clone().unwrap_or_default());
                let mut result = self
                    .kernel_browser_operation_admitted(
                        &user,
                        Some(admission),
                        "host.browser",
                        params,
                    )
                    .await?;
                super::kernel_browser_favicons::name_favicons(&mut result, None);
                if !caller.is_terminal_caller() {
                    super::kernel_browser_password_save::strip_owner_only_dialogs(&mut result);
                }
                return Ok(result);
            }
        };
        let room_control = match &request {
            KernelBrowserDisplayRequest::Suspend {
                subscription_id, ..
            }
            | KernelBrowserDisplayRequest::Resume {
                subscription_id, ..
            } => self.is_room_display(subscription_id),
            _ => false,
        };
        let mirror_control = features::mirror_enabled()
            && matches!(
                &request,
                KernelBrowserDisplayRequest::Takeover { .. }
                    | KernelBrowserDisplayRequest::Release { .. }
                    | KernelBrowserDisplayRequest::Actors
            );
        if !(room_control || features::display_enabled() || mirror_control) {
            return Err(host_error("MD-DISPLAY: display disabled".into()));
        }
        Box::pin(self.kernel_browser_display_request_in_room(
            caller,
            request,
            download_room.as_deref(),
        ))
        .await
    }
    pub(crate) async fn kernel_browser_display_attach(
        &self,
        caller: &crate::runtime::command::KernelCommand,
        subscription_id: String,
        generation: u64,
    ) -> Result<serde_json::Value, DaemonError> {
        self.kernel_browser_display_request(
            caller,
            KernelBrowserDisplayRequest::Attach {
                subscription_id,
                generation,
            },
        )
        .await
    }
    /// MP-08/MP-10/MP-11:535 registration keeps525 as the sole resume authority.
    pub(crate) async fn kernel_browser_display_resume_attach(
        &self,
        caller: &crate::runtime::command::KernelCommand,
        subscription_id: String,
        generation: u64,
    ) -> Result<serde_json::Value, DaemonError> {
        if self.is_room_display(&subscription_id) {
            return self
                .room_display_control(
                    &caller.caller,
                    &subscription_id,
                    generation,
                    crate::transport::room_shared_display::RoomDisplayCommand::ResumeAttach {},
                )
                .await;
        }
        let binding = self
            .kernel_browser_display_request(
                caller,
                KernelBrowserDisplayRequest::Resume {
                    subscription_id,
                    generation,
                },
            )
            .await?;
        let id = binding
            .get("subscription_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| host_error("MP-11: missing resumed binding".into()))?;
        let generation = binding
            .get("generation")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| host_error("MP-11: missing resumed generation".into()))?;
        self.kernel_browser_display_attach(caller, id.into(), generation)
            .await?;
        Ok(binding)
    }
    /// Row 2273 (WORK_RULES 12, agent parity): true when `caller` is an admitted agent acting
    /// for this kernel's owner — a live local owner agent/job (`reach:` or active `/sudo`),
    /// a live owner-approved local access grant, or an agent request forwarded through a verified
    /// paired gateway of the same owner (`dispatch_on_behalf_of`).
    ///
    /// Unauthenticated callers, raw `RelayPeer` transport, foreign users, and revoked/unknown
    /// grants return `false`.
    pub(crate) fn is_admitted_owner_browser_agent(
        &self,
        caller: &crate::runtime::command::KernelCommand,
    ) -> bool {
        use crate::local::KernelConnectionClass;
        let caller_user = crate::runtime::command::caller_user_id(&caller.caller);
        if !self.is_gateway_owner(&caller_user) {
            return false;
        }
        match caller.caller.connection_class {
            Some(KernelConnectionClass::KernelAgent) => {
                if let Some(reach) = self.reach_for_id(&caller.caller.caller_id) {
                    return self.is_gateway_owner(&reach.owner_user_id);
                }
                if caller.caller.caller_id.starts_with("sudo:") {
                    return self
                        .sudo_window_bound(&caller.caller.caller_id)
                        .is_ok_and(|turn| self.is_gateway_owner(&turn.owner_user_id));
                }
                false
            }
            Some(KernelConnectionClass::ExternalAgent) => {
                if caller.forwarded_for_agent.is_some() {
                    return true;
                }
                self.access_grant_summary(&caller.caller.caller_id)
                    .is_some_and(|grant| self.is_gateway_owner(&grant.owner_user_id))
            }
            _ => false,
        }
    }

    /// User and stable browser actor for either an authenticated owner terminal or an admitted
    /// agent of this kernel's owner (row 2273).
    pub(crate) fn kernel_browser_caller_context(
        &self,
        caller: &crate::runtime::command::KernelCommand,
    ) -> Result<(String, String), DaemonError> {
        use sha2::{Digest, Sha256};
        if caller
            .terminal_lifetime
            .as_ref()
            .is_some_and(|lifetime| !lifetime.is_live())
        {
            return Err(host_error("MD-3: terminal connection closed".into()));
        }
        if caller.caller.is_terminal_caller() {
            return self.kernel_browser_terminal_actor(&caller.caller);
        }
        if self.slice_kernel_id().is_some() {
            return Err(host_error(
                "MD-3: the home kernel owns the user-domain browser".into(),
            ));
        }
        if !self.is_admitted_owner_browser_agent(caller) {
            return Err(host_error(
                "MD-3: authenticated terminal or owner agent required".into(),
            ));
        }
        let user = self.provider_account_authority_owner_user_id(
            &crate::runtime::command::caller_user_id(&caller.caller),
        );
        let forwarded_key = match &caller.forwarded_for_agent {
            Some(crate::runtime::command::ForwardedAgent::InChariox {
                kernel, grant_id, ..
            }) => Some((kernel.as_str(), grant_id.as_str())),
            _ => None,
        };
        let bytes = serde_json::to_vec(&(&caller.caller, forwarded_key))
            .map_err(|_| host_error("MD-3: invalid caller".into()))?;
        Ok((user, format!("agent-client:{:x}", Sha256::digest(bytes))))
    }

    pub(crate) fn kernel_browser_terminal_context(
        &self,
        caller: &crate::runtime::command::KernelCommand,
    ) -> Result<(String, String), DaemonError> {
        if caller
            .terminal_lifetime
            .as_ref()
            .is_some_and(|lifetime| !lifetime.is_live())
        {
            return Err(host_error("MD-3: terminal connection closed".into()));
        }
        self.kernel_browser_terminal_actor(&caller.caller)
    }
    /// The user and browser actor of an authenticated terminal, from its caller alone.
    pub(crate) fn kernel_browser_terminal_actor(
        &self,
        caller: &crate::runtime::command::KernelCaller,
    ) -> Result<(String, String), DaemonError> {
        use sha2::{Digest, Sha256};
        if self.slice_kernel_id().is_some() {
            return Err(host_error(
                "MD-3: the home kernel owns the user-domain browser".into(),
            ));
        }
        if !caller.is_terminal_caller() {
            return Err(host_error("MD-3: authenticated terminal required".into()));
        }
        let user = self.provider_account_authority_owner_user_id(
            &crate::runtime::command::caller_user_id(caller),
        );
        let bytes =
            serde_json::to_vec(caller).map_err(|_| host_error("MD-3: invalid caller".into()))?;
        Ok((user, format!("terminal:{:x}", Sha256::digest(bytes))))
    }
    /// Holds the actor of `context` registered until the connection that uses it ends.
    pub(crate) fn kernel_browser_terminal_lease(
        &self,
        (user, actor): &(String, String),
    ) -> crate::runtime::kernel_browser_host::TerminalLease {
        self.owned.kernel_browser_host.lease_terminal(user, actor)
    }

    /// Row 1347: subscribe a remote viewer to per-tab Opus audio capture on the home browser host.
    pub(crate) async fn kernel_browser_audio_subscribe(
        &self,
        user: &str,
        tab_id: &str,
        generation: u64,
    ) -> Result<serde_json::Value, DaemonError> {
        let host = self.owned.kernel_browser_host.clone();
        let user = user.to_owned();
        let tab_id = tab_id.to_owned();
        tokio::task::spawn_blocking(move || host.audio_subscribe(&user, &tab_id, generation))
            .await
            .map_err(|_| host_error("Row 1347: browser audio subscribe task failed".into()))?
            .map_err(host_error)
    }

    /// Row 1347: wait for the next batch of Opus frames for an active remote browser audio subscription.
    pub(crate) async fn kernel_browser_audio_next(
        &self,
        user: &str,
        subscription_id: &str,
        wait_ms: u32,
        cancellation: std::sync::Arc<
            crate::runtime::browser_controller_process::BrowserCancellation,
        >,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        let host = self.owned.kernel_browser_host.clone();
        let user = user.to_owned();
        let subscription_id = subscription_id.to_owned();
        tokio::task::spawn_blocking(move || {
            host.audio_next(&user, &subscription_id, wait_ms, &cancellation)
        })
        .await
        .map_err(|_| host_error("Row 1347: browser audio next task failed".into()))?
        .map_err(host_error)
    }

    /// Row 1347: release a remote viewer's browser audio subscription on disconnect, unwatch, or lock.
    pub(crate) async fn kernel_browser_audio_unsubscribe(
        &self,
        user: &str,
        subscription_id: &str,
    ) -> Result<(), DaemonError> {
        let host = self.owned.kernel_browser_host.clone();
        let user = user.to_owned();
        let subscription_id = subscription_id.to_owned();
        tokio::task::spawn_blocking(move || host.audio_unsubscribe(&user, &subscription_id))
            .await
            .map_err(|_| host_error("Row 1347: browser audio unsubscribe task failed".into()))?
            .map_err(host_error)
    }

    /// MD-3/display: typed internal seam for the coordinator-owned public adapter.
    /// Retains the capture/Vault barrier; never accepts a client-supplied user/actor.
    /// L3: the direct worker frame channel for this user's native displays.
    pub(crate) fn kernel_browser_direct_frames(
        &self,
        caller: &crate::runtime::command::KernelCommand,
    ) -> Option<std::sync::Arc<crate::runtime::browser_controller_process::DirectFrames>> {
        let user = self.provider_account_authority_owner_user_id(
            &crate::runtime::command::command_caller_user_id(caller),
        );
        self.owned.kernel_browser_host.direct_frames(&user)
    }

    /// L3: keeps a display subscription and browser activity fresh while direct frames stream
    /// or hand over back to Node without crossing `protected_request_admitted`.
    pub(crate) fn touch_kernel_browser_display_subscription(
        &self,
        caller: &crate::runtime::command::KernelCommand,
        subscription_id: &str,
    ) {
        let user = self.provider_account_authority_owner_user_id(
            &crate::runtime::command::command_caller_user_id(caller),
        );
        self.owned
            .kernel_browser_host
            .touch_display_subscription(&user, subscription_id);
    }

    pub(crate) async fn kernel_browser_display_request(
        &self,
        caller: &crate::runtime::command::KernelCommand,
        request: KernelBrowserDisplayRequest,
    ) -> Result<serde_json::Value, DaemonError> {
        self.kernel_browser_display_request_in_room(caller, request, None)
            .await
    }

    async fn kernel_browser_display_request_in_room(
        &self,
        caller: &crate::runtime::command::KernelCommand,
        request: KernelBrowserDisplayRequest,
        download_room: Option<&str>,
    ) -> Result<serde_json::Value, DaemonError> {
        // A person's input is logged with its outcome: a card that takes none shows nothing
        // on the page, and the log is how the agent that raised it reads why.
        let input = match &request {
            KernelBrowserDisplayRequest::Input { binding, input }
            | KernelBrowserDisplayRequest::RegionInput { binding, input, .. } => Some((
                binding.tab_id.clone(),
                binding.generation,
                binding.document_id.clone(),
                super::browser_input_log::input_kind(input),
            )),
            _ => None,
        };
        let result = self
            .kernel_browser_display_request_unlogged(caller, request, download_room)
            .await;
        if let Some((tab_id, generation, document_id, kind)) = input {
            self.browser_input_log.record(
                &tab_id,
                super::browser_input_log::InputOutcome {
                    at_ms: crate::session::unix_epoch_ms(),
                    kind,
                    generation,
                    document_id,
                    reason: result
                        .as_ref()
                        .err()
                        .map(super::browser_input_log::refusal_reason),
                },
            );
        }
        result
    }

    async fn kernel_browser_display_request_unlogged(
        &self,
        caller: &crate::runtime::command::KernelCommand,
        request: KernelBrowserDisplayRequest,
        download_room: Option<&str>,
    ) -> Result<serde_json::Value, DaemonError> {
        let room_control = request.room_control();
        if let Some((id, generation, command)) = room_control {
            if self.is_room_display(id) {
                return self
                    .room_display_control(&caller.caller, id, generation, command)
                    .await;
            }
        }
        // Unparking a Room display needs nothing: the next capture goes straight to the producer.
        if let KernelBrowserDisplayRequest::Park {
            subscription_id,
            generation,
            parked: false,
            ..
        } = &request
        {
            if self.is_room_display(subscription_id) {
                return Ok(serde_json::json!({"generation":generation,"parked":false}));
            }
        }
        use crate::session::{EnvironmentActor, EnvironmentActorKind};
        // MP-08/MP-10/MP-11: ingress-to-admission timing contains no binding.
        let input_at = matches!(
            &request,
            KernelBrowserDisplayRequest::Input { .. }
                | KernelBrowserDisplayRequest::RegionInput { .. }
        )
        .then(std::time::Instant::now);
        let (user, actor) = self.kernel_browser_caller_context(caller)?;
        let is_terminal = caller.is_terminal_caller();
        let host = &self.owned.kernel_browser_host;
        let admission =
            host.admit_terminal(&user, caller.terminal_lifetime.clone().unwrap_or_default());
        let mut film = false;
        let mut params = match request {
            KernelBrowserDisplayRequest::NegotiatedSubscribe {
                tab_id,
                generation,
                target,
                codecs,
                bitrate,
                device_scale_factor,
                initial_push,
                tab_display,
                viewer_density_stills,
                resize_rebind,
                focused,
            } => {
                let mut params = serde_json::json!({"op":"display_subscribe","tab_id":tab_id,"generation":generation,"codecs":codecs,"bitrate":bitrate,"device_scale_factor":device_scale_factor});
                if !is_terminal {
                    if target.is_some() {
                        return Err(host_error(
                            "MD-DISPLAY: masked display supports whole-page tab subscriptions only; omit target".into(),
                        ));
                    }
                    params["_masked_display"] = true.into();
                }
                if tab_display {
                    params["tab_display"] = true.into();
                }
                if viewer_density_stills {
                    params["viewer_density_stills"] = true.into();
                }
                if resize_rebind {
                    params["resize_rebind"] = true.into();
                }
                if let Some(focused) = focused {
                    params["focused"] = focused.into();
                }
                if let Some(target) = target {
                    params["target"] = serde_json::to_value(target)
                        .map_err(|_| host_error("MP-11: invalid display target".into()))?;
                }
                if initial_push {
                    params["initial_push"] = true.into();
                }
                params
            }
            KernelBrowserDisplayRequest::EncodedCapture {
                subscription_id,
                generation,
                after_sequence,
                push,
            } => {
                let mut params = serde_json::json!({"op":"screenshot","display_subscription_id":subscription_id,"generation":generation,"after_sequence":after_sequence,"bound_frames":true});
                if let Some(push) = push {
                    params["push"] =
                        serde_json::json!({"reset":push.reset,"congested":push.congested});
                }
                params
            }
            KernelBrowserDisplayRequest::Attach {
                subscription_id,
                generation,
            } => {
                serde_json::json!({"op":"display_attach","subscription_id":subscription_id,"generation":generation})
            }
            KernelBrowserDisplayRequest::Suspend {
                subscription_id,
                generation,
            } => {
                serde_json::json!({"op":"display_suspend","subscription_id":subscription_id,"generation":generation})
            }
            KernelBrowserDisplayRequest::Resume {
                subscription_id,
                generation,
            } => {
                serde_json::json!({"op":"display_resume","subscription_id":subscription_id,"generation":generation})
            }
            KernelBrowserDisplayRequest::Park {
                subscription_id,
                generation,
                parked,
                watch,
            } => {
                serde_json::json!({"op":"display_park","subscription_id":subscription_id,"generation":generation,"parked":parked,"watch":watch})
            }
            KernelBrowserDisplayRequest::Film {
                subscription_id,
                generation,
                spot,
            } => {
                let screen = spot.as_ref().and_then(|_| self.film_screen(caller));
                film = screen.is_some();
                if film {
                    self.hide_films_at_lock(&user);
                }
                serde_json::json!({"op":"display_film","subscription_id":subscription_id,"generation":generation,"spot":spot,"screen":screen})
            }
            KernelBrowserDisplayRequest::Focus {
                subscription_id,
                generation,
                focused,
            } => {
                serde_json::json!({"op":"display_focus","subscription_id":subscription_id,"generation":generation,"focused":focused})
            }
            KernelBrowserDisplayRequest::Capture { tab_id, generation } => {
                let mut params = serde_json::json!({"op":"screenshot","tab_id":tab_id,"generation":generation,"bound_frames":true});
                if !is_terminal {
                    params["_capture_protection"] = true.into();
                }
                params
            }
            KernelBrowserDisplayRequest::CaptureRegion {
                tab_id,
                generation,
                frame_width,
                frame_height,
            } => {
                serde_json::json!({"op":"screenshot","tab_id":tab_id,"generation":generation,"bound_frames":true,"_capture_protection":true,"_capture_viewport":{"width":frame_width,"height":frame_height}})
            }
            KernelBrowserDisplayRequest::Input { binding, input } => {
                if binding.document_id.is_empty() || binding.document_id.len() > 256 {
                    return Err(host_error("MD-3: observed document required".into()));
                }
                // MP-08/MP-10/MP-11: only this admitted human display path may
                // use asynchronous wheel dispatch; agent calls keep their ack.
                serde_json::json!({"op":"input","_display_input":true,"tab_id":binding.tab_id,"generation":binding.generation,"document_id":binding.document_id,"input":input})
            }
            KernelBrowserDisplayRequest::RegionInput {
                binding,
                binding_id,
                sequence,
                input,
            } => {
                if binding.document_id.is_empty() || binding.document_id.len() > 256 {
                    return Err(host_error(
                        "MP-11: observed region document required".into(),
                    ));
                }
                serde_json::json!({"op":"input","_display_input":true,"tab_id":binding.tab_id,"generation":binding.generation,"document_id":binding.document_id,"binding_id":binding_id,"sequence":sequence,"input":input})
            }
            KernelBrowserDisplayRequest::Takeover { tab_id, generation } => {
                let (kind, label) = if is_terminal {
                    (EnvironmentActorKind::Human, "Human")
                } else {
                    (EnvironmentActorKind::Agent, "Agent")
                };
                let outcome = host
                    .request_takeover_admitted(
                        &user,
                        EnvironmentActor::new(actor, kind, label),
                        &tab_id,
                        generation,
                        Some(&admission),
                    )
                    .map_err(host_error)?;
                return serde_json::to_value(outcome)
                    .map_err(|_| host_error("MD-3: invalid takeover outcome".into()));
            }
            KernelBrowserDisplayRequest::Release { tab_id, generation } => {
                host.release_input(&user, &actor, &tab_id, generation)
                    .map_err(host_error)?;
                // An agent waiting for the person continues now, not at the next periodic sweep.
                self.schedule_agent_lifecycle_sweep();
                return Ok(serde_json::json!({"released":true}));
            }
            KernelBrowserDisplayRequest::Actors => {
                return host.actor_snapshot(&user).map_err(host_error)
            }
        };
        params["observed_by"] = serde_json::json!(actor);
        if let Some(room) = download_room {
            params["_download_session"] = serde_json::json!(room);
        }
        if let Some(at) = input_at {
            crate::transport::kernel_browser_display::timing("input_admission", at);
        }
        let mut result = self
            .kernel_browser_operation_admitted(&user, Some(admission), "host.browser", params)
            .await?;
        if film {
            self.film_opened(&user).await;
        }
        // PERF_AUDIT 4.2.2/4.2.6: the window a person's Chrome UI input left is read after the
        // serial input lane is free (a read inside it queued every later key) and joins this reply.
        // The relay's input turn for this lane is given back too: a typed URL otherwise waited one
        // omnibox read per character, and its Enter reached Chrome 0.3-0.5 s late.
        let follow = input_at
            .and(result.as_object_mut())
            .and_then(|reply| reply.remove("_follow"));
        if let Some(follow) = follow {
            crate::transport::relay_client::release_input_turn();
            let admission =
                host.admit_terminal(&user, caller.terminal_lifetime.clone().unwrap_or_default());
            let params = serde_json::json!({"op":"chrome_window_follow","tab_id":follow["tab_id"],"switches":follow["switches"],"observed_by":actor});
            if let Ok(followed) = self
                .kernel_browser_operation_admitted(&user, Some(admission), "host.browser", params)
                .await
            {
                if let Some(window) = followed.get("chrome_window") {
                    result["chrome_window"] = window.clone();
                }
            }
        }
        // A person's input is answered by the frame it causes. The Tab state the host returned has
        // already reconciled the kernel's ledger; the reply keeps only what a client reads (the
        // generation, and the Chrome window a band input left), so no Tab list with every favicon
        // queues ahead of the input's frame on the viewer's link.
        if input_at.is_some() {
            let mut reply = serde_json::json!({ "generation": result["generation"] });
            if let Some(window) = result
                .get("chrome_window")
                .filter(|window| !window.is_null())
            {
                reply["chrome_window"] = window.clone();
            }
            result = reply;
        }
        Ok(result)
    }
    pub(super) fn kernel_browser_agent(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Option<crate::agent::AgentInstance> {
        self.user_domain_agent_authority(run).ok()
    }
}

fn kernel_browser_loader_spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: LOADER.into(),
        description: "Load the kernel browser tools: the user's own browser, with every tab. Every agent has it; loading needs no approval, no focus and no delegation. Load again when the tools are gone. If effective=after_provider_reload, end this turn; Chariox refreshes the tools and automatically continues the request.".into(),
        input_schema: serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
    }
}

fn kernel_browser_main_spec() -> RuntimeToolSpec {
    RuntimeToolSpec {
        name: BROWSER.into(),
        description: "MD-3: control the user's kernel browser outside sessions/slices. Any Room agent may read, join and use any tab in the Room's browser (person-, page- or idle-agent-opened); only a tab another agent is actively using refuses mutations with agent_tab_busy (read or use another tab). Read state/snapshot/screenshot to obtain tab IDs, generation and document_id. Stay in one tab for a task: reuse your current tab with navigate (tab_id, generation, url) instead of opening extra tabs; open reuses your existing tab when you have one, so pass new_tab:true on open only when asked for another tab. If a snapshot is too large, find returns matching fields/buttons/links with node_ref, labels and bounds: {op:find,tab_id,generation,query,kind:field|button|link|container|any}; container finds a box with its buttons; matches carry click x,y. query is a case-insensitive substring of a label, role, id, name, placeholder or control text; empty query lists controls. Results are bounded: to continue repeat the same find with next_offset as offset and its document_id beside command. A changed document requires a fresh find. Find never returns field values; Downloads appear in state.downloads (in_progress/done/failed/cancelled); a done path is readable with file tools until the Room ends or the browser stops. Downloads are limited to 256 MiB per file and 1 GiB per Room. Cancel with cancel_download and its download_id, tab_id and generation. The input op requires the observed document_id beside command and accepts click/text/key/scroll/upload; scroll with target=node_ref scrolls that node into view; upload uses target=node_ref from snapshot and path (or paths, 1 through 20 files, 512 MiB total) inside the Room workspace; traversal and symlink escapes are refused; only input type=file is supported, not drop zones or chooser buttons; click/scroll x,y are CSS pixels inside the tab's page (screenshot pixels / device_scale_factor; a resized tab takes its larger page). Action replies carry the acted tab and tabs_changed; op state lists all tabs. Pending dialogs appear in state.dialogs; answer with dialog using its dialog_id, tab_id, document_id, generation and action accept/dismiss (optional prompt_text, empty allowed). Permission dialogs use accept for Allow and dismiss for Deny; unanswered requests deny after 30 seconds. screenshot returns the viewport; add node_ref (from a snapshot), clip {x,y,width,height} in CSS pixels inside the viewport, or full_page:true (one image pixel per CSS pixel, cut at 16000 px) to get one element, a region or the whole page; full_page uses viewport masks when the page fits; a taller page with a plain Vault-filled field requires a masked viewport screenshot instead. save writes the bytes of an image or other resource the page shows (node_ref from a snapshot, or an http(s) or data url; fetched with the page's own session) to path inside the Room workspace: {path, bytes, mime_type, sha256}, at most 25 MiB; paths outside the workspace, .. and symlink escapes are refused. wait ends when a condition holds, so do not poll snapshots: text (case-insensitive, as the page shows it to you), node_ref (that node is on the page) or url_contains, with timeout_ms up to 30000; it answers {matched, waited_ms} with the tab state, and matched false means the time ran out. still_loading:true from open or navigate: the server has not answered yet; wait, do not navigate again. Camera, microphone and screen capture are unavailable. A first state/snapshot/screenshot starts a browser that is not running; after a stop only start brings it back. If start fails, the error ends with its browser_* reason class (for example browser_disk_full): retry start once, then tell the owner in plain words that the browser did not start. Never ask the owner to allow browser access for a failed start. Vault input is separate.".into(),
        input_schema: serde_json::json!({"type":"object","properties":{"document_id":{"type":"string","minLength":1,"maxLength":256},"command":{"type":"object","properties":{"op":{"type":"string","enum":["start","state","stop","restart","open","close","navigate","mute","snapshot","find","input","dialog","cancel_download","screenshot","save","wait"]},"tab_id":{"type":"string"},"generation":{"type":"integer","minimum":1},"url":{"type":"string"},"muted":{"type":"boolean","description":"mute: true to silence audio, false to unmute."},"new_tab":{"type":"boolean","description":"open: true opens a new tab instead of reusing your current tab; use only when asked."},"query":{"type":"string","maxLength":512,"description":"find: label, role, id, name, placeholder or control text substring; empty lists controls."},"kind":{"type":"string","enum":["field","button","link","container","any"],"description":"find: the control kind."},"offset":{"type":"integer","minimum":0,"maximum":100000,"description":"find: next_offset from a prior page; pass its document_id beside command."},"node_ref":{"type":"string","description":"screenshot, save or wait: a top-level node_ref from a fresh snapshot (backend:N). A screenshot never scrolls: scroll to an off-screen node first (input scroll with target)."},"clip":{"type":"object","properties":{"x":{"type":"integer","minimum":0},"y":{"type":"integer","minimum":0},"width":{"type":"integer","minimum":1},"height":{"type":"integer","minimum":1}},"required":["x","y","width","height"],"additionalProperties":false,"description":"screenshot: a region in CSS pixels inside the state viewport."},"full_page":{"type":"boolean","description":"screenshot: true captures the whole page."},"text":{"type":"string","minLength":1,"maxLength":512,"description":"wait: text that must show on the page."},"url_contains":{"type":"string","minLength":1,"maxLength":512,"description":"wait: part of the tab's URL."},"timeout_ms":{"type":"integer","minimum":0,"maximum":30000,"description":"wait: how long to wait at most."},"path":{"type":"string","minLength":1,"maxLength":4096,"description":"save: the file to write, relative to the Room workspace or an absolute path inside it."},"subscription_id":{"type":"string"},"document_id":{"type":"string","minLength":1,"maxLength":256},"download_id":{"type":"string","minLength":1,"maxLength":128},"dialog_id":{"type":"string","minLength":1,"maxLength":256},"action":{"type":"string","enum":["accept","dismiss"]},"prompt_text":{"type":"string","maxLength":2048},"input":{"type":"object","properties":{"kind":{"type":"string","enum":["click","text","key","scroll","upload"]},"target":{"type":"string","description":"Upload: node_ref from a fresh snapshot of an input type=file. Scroll: a node_ref to scroll into view instead of x, y and deltas."},"path":{"type":"string","minLength":1,"maxLength":4096,"description":"Upload: a file relative to the Room workspace, or an absolute path inside it. Use path or paths."},"paths":{"type":"array","minItems":1,"maxItems":20,"items":{"type":"string","minLength":1,"maxLength":4096}},"x":{"type":"integer","minimum":0},"y":{"type":"integer","minimum":0},"text":{"type":"string","maxLength":16384},"key":{"type":"string","minLength":1,"maxLength":16,"description":"Named navigation/editing key or a single printable character; validated by the shared browser input path."},"modifiers":{"type":"integer","minimum":0,"maximum":15,"description":"Optional bounded CDP keyboard bitset: Alt=1, Ctrl=2, Meta=4, Shift=8; omitted means zero."},"delta_x":{"type":"integer","minimum":-10000,"maximum":10000},"delta_y":{"type":"integer","minimum":-10000,"maximum":10000}},"required":["kind"],"additionalProperties":false}},"required":["op"],"additionalProperties":false}},"required":["command"],"additionalProperties":false}),
    }
}

/// Whether this tool is in an agent's catalog only once the agent used `chariox.load_kernel_browser`
/// or `chariox.load_kernel_computer`: the agent asked for it, so its run lists it at once.
pub(crate) fn listed_once_loaded(name: &str) -> bool {
    [
        BROWSER,
        PASTE,
        super::kernel_browser_vault_capture::CAPTURE,
        super::kernel_browser_vault_capture::FILL,
        super::owner_handoff_runtime::HANDOFF,
        super::kernel_computer_runtime::TOOL,
    ]
    .contains(&name)
}

#[cfg(test)]
pub(super) fn all_kernel_browser_tool_specs_for_test() -> Vec<RuntimeToolSpec> {
    vec![
        kernel_browser_loader_spec(),
        super::kernel_browser_secret_runtime::paste_spec(),
        super::kernel_browser_vault_capture::capture_spec(),
        super::kernel_browser_vault_capture::fill_spec(),
        super::owner_handoff_runtime::owner_handoff_spec_for_test(),
        kernel_browser_main_spec(),
    ]
}

impl KernelRuntimeState {
    pub(super) fn kernel_browser_tool_specs(
        &self,
        runs: &[crate::provider::RuntimeProviderRun],
    ) -> Vec<RuntimeToolSpec> {
        let [run] = runs else {
            return Vec::new();
        };
        let loader = kernel_browser_loader_spec();
        let Some(agent) = self.kernel_browser_agent(run) else {
            // Every local Room agent may load the browser; leased and remote runs may not.
            if self.room_agent_tools_enabled() && self.user_domain_agent_placement(run).is_ok() {
                return vec![loader];
            }
            return Vec::new();
        };
        let mut tools = vec![loader];
        if self.owned.kernel_browser_host.is_loaded(
            &self.provider_account_authority_owner_user_id(agent.owner_user_id()),
            agent.id(),
        ) {
            tools.push(super::kernel_browser_secret_runtime::paste_spec());
            tools.push(super::kernel_browser_vault_capture::capture_spec());
            tools.push(super::kernel_browser_vault_capture::fill_spec());
            tools.extend(self.owner_handoff_tool_spec());
            tools.push(kernel_browser_main_spec());
        }
        tools
    }
    pub(super) async fn try_kernel_browser_tool(
        &self,
        token: &str,
        name: &str,
        arguments: serde_json::Value,
    ) -> Option<Result<RuntimeToolResult, DaemonError>> {
        if let Some(result) = self
            .try_kernel_computer_tool(token, name, arguments.clone())
            .await
        {
            return Some(result);
        }
        if ![
            LOADER,
            BROWSER,
            PASTE,
            super::kernel_browser_vault_capture::CAPTURE,
            super::kernel_browser_vault_capture::FILL,
            super::owner_handoff_runtime::HANDOFF,
        ]
        .contains(&name)
        {
            return None;
        }
        Some(self.kernel_browser_tool(token, name, arguments).await)
    }
    async fn kernel_browser_tool(
        &self,
        token: &str,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let runs = self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(token);
        let [run] = runs.as_slice() else {
            return Err(host_error(
                "MD-3: admitted local provider run required".into(),
            ));
        };
        let host = self.owned.kernel_browser_host.clone();
        if name == LOADER {
            // MP-08/MP-11 R2: keep the authenticated caller across the owner wait.
            return self
                .with_room_provider_origin(run.agent_instance_id(), Some(run.id()))
                .kernel_browser_loader(run, arguments)
                .await;
        }
        let agent = self.user_domain_tool_agent(run).await?;
        let user = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let authority = self.clone();
        let auth_token = token.to_string();
        let run_id = run.id().to_string();
        let admission = host
            .admit(&user, agent.id())
            .map_err(host_error)?
            .with_agent_label(agent.alias())
            .with_authority(move || {
                let runs = authority
                    .owned
                    .provider_store
                    .get_runs_by_runtime_mcp_auth_token(&auth_token);
                let [current] = runs.as_slice() else {
                    return false;
                };
                current.id() == run_id && authority.kernel_browser_agent(current).is_some()
            });
        if name == super::owner_handoff_runtime::HANDOFF {
            return self
                .kernel_browser_handoff(&agent, arguments, admission)
                .await;
        }
        if [
            PASTE,
            super::kernel_browser_vault_capture::CAPTURE,
            super::kernel_browser_vault_capture::FILL,
        ]
        .contains(&name)
        {
            let scope = crate::runtime::kernel_browser_host::KernelBrowserHost::profile_key(
                &self.provider_account_authority_owner_user_id(agent.owner_user_id()),
            );
            let session = run.session_id();
            let result = match name {
                super::kernel_browser_vault_capture::CAPTURE => {
                    self.kernel_browser_capture(token, session, &agent, arguments, admission)
                        .await
                }
                super::kernel_browser_vault_capture::FILL => {
                    self.kernel_browser_fill_field(token, session, &agent, arguments, admission)
                        .await
                }
                _ => {
                    self.kernel_browser_paste_secret(session, &agent, arguments, admission, false)
                        .await
                }
            };
            return result.map_err(|error| {
                self.owned
                    .kernel_browser_secret_observations
                    .scrub_error(&scope, error)
            });
        }
        let mut params = browser_tool_params(arguments)?;
        let find = params
            .as_object_mut()
            .and_then(|params| params.remove("_find"));
        if matches!(params["op"].as_str(), Some("open" | "navigate" | "input")) {
            params["_web_bot_auth"] = self
                .web_bot_auth_browser_material(run.session_id(), agent.id())
                .await?;
        }
        if params["input"]["kind"] == "upload" {
            params["_upload_roots"] =
                serde_json::json!([self.room_project_directory(run.session_id())?]);
        }
        if params["op"] == "save" {
            params["_save_roots"] =
                serde_json::json!([self.room_project_directory(run.session_id())?]);
        }
        let op = params["op"].as_str().unwrap_or_default().to_owned();
        let acting_tab = params["tab_id"].as_str().map(str::to_owned);
        params["_download_session"] = serde_json::json!(agent.session_id());
        apply_assistant_browser_scope(&mut params, &op, run.is_assistant());
        let mut payload = if params["op"] == "wait" {
            self.kernel_browser_wait(&user, admission, params).await?
        } else {
            self.kernel_browser_operation_admitted(&user, Some(admission), "host.browser", params)
                .await?
        };
        if let Some(find) = find {
            payload = super::kernel_browser_find::project(payload, find, acting_tab.as_deref())?;
        }
        payload = super::kernel_browser_reply::slim_for_agent(
            agent.id(),
            &op,
            acting_tab.as_deref(),
            payload,
        );
        image_for_mcp(&mut payload);
        Ok(RuntimeToolResult { ok: true, payload })
    }
}
/// The host puts a screenshot's PNG under `data_base64`; MCP delivery turns `image_base64` into one
/// image content block, so the base64 never stays in the 64 KiB text part.
pub(super) fn image_for_mcp(payload: &mut serde_json::Value) {
    if let Some(data) = payload
        .as_object_mut()
        .and_then(|object| object.remove("data_base64"))
    {
        payload["image_base64"] = data;
    }
}
impl KernelRuntimeState {
    /// Every local agent has the kernel browser, like Apps: loading only lists
    /// its tools; nothing is granted, so there is no card, focus or delegation.
    async fn kernel_browser_loader(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        if !arguments
            .as_object()
            .is_some_and(|arguments| arguments.is_empty())
        {
            return Err(host_error("MD-3: the loader takes no arguments".into()));
        }
        let agent = self.user_domain_agent_placement(run)?;
        self.authorize_current_external_command()?;
        let host = &self.owned.kernel_browser_host;
        let user = self.provider_account_authority_owner_user_id(agent.owner_user_id());
        let previous_catalog = self.runtime_catalog_signature_for_agent(&agent);
        let already_loaded = host.is_loaded(&user, agent.id());
        host.load_for(
            &user,
            agent.id(),
            crate::runtime::kernel_browser_host::KernelBrowserCapability::Browser,
        );
        Ok(self.runtime_catalog_loader_result(
            &agent,
            &previous_catalog,
            already_loaded,
            serde_json::json!({"loaded": BROWSER}),
        ))
    }
}

/// Row 1373: an Assistant works directly for the person, so tabs it opens belong to the
/// person's Browser scope (`owner_room_id: null`) and come to front rather than hiding
/// behind the person's current tab. Regular Room agents stay Room-scoped and backgrounded.
fn apply_assistant_browser_scope(params: &mut serde_json::Value, op: &str, is_assistant: bool) {
    if let Some(object) = params.as_object_mut() {
        object.remove("_person_tab");
        object.remove("_bring_to_front");
    }
    if is_assistant {
        params["_person_tab"] = serde_json::json!(true);
        if op == "open" {
            params["_bring_to_front"] = serde_json::json!(true);
        }
    }
}

pub(super) fn host_error(message: String) -> DaemonError {
    crate::error::HostFailure::from(message).into_daemon("kernel_browser")
}

fn validate_sign_out_site(raw: &str) -> Result<(), DaemonError> {
    let trimmed = raw.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(host_error(
            "Row 745: site must be a valid domain or host name".into(),
        ));
    }
    let ipv6 = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if ipv6.contains(':')
        && ipv6
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
    {
        return Ok(());
    }
    if trimmed.contains("..")
        || trimmed.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err(host_error(
            "Row 745: site must be a valid domain or host name".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod document_tests {
    use super::*;
    /// Pausing a Room display must reach the worker as a pause; resuming needs no worker call (the next capture does).
    #[test]
    fn mp08_a_parked_room_display_becomes_a_worker_park() {
        let park = |parked| KernelBrowserDisplayRequest::Park {
            subscription_id: "room-display".into(),
            generation: 3,
            parked,
            watch: true,
        };
        assert_eq!(
            park(true).room_control(),
            Some((&"room-display".to_owned(), 3, RoomDisplayCommand::Park {}))
        );
        assert!(park(false).room_control().is_none());
    }
    #[test]
    fn md3_local_terminals_have_distinct_stable_browser_actors() {
        use crate::runtime::command::{KernelCommand, KernelCommandSource};
        use crate::runtime::router::CommandRouter;
        let app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let state = router.runtime_state();
            let request = crate::local::LocalDaemonRequest::KernelBrowser(
                crate::local::KernelBrowserRequest {
                    command: KernelBrowserCommand::State,
                },
            );
            let context = |caller| {
                KernelCommand::from_local_request_with_caller(
                    "same-retry-id",
                    KernelCommandSource::LocalCli,
                    caller,
                    None,
                    None,
                    &request,
                )
            };
            let a = context(
                router
                    .local_terminal_caller(KernelCommandSource::LocalCli, "kernel-connection-a")
                    .await,
            );
            let b = context(
                router
                    .local_terminal_caller(KernelCommandSource::LocalCli, "kernel-connection-b")
                    .await,
            );
            let retry = context(
                router
                    .local_terminal_caller(KernelCommandSource::LocalCli, "kernel-connection-a")
                    .await,
            );
            let (user_a, actor_a) = state.kernel_browser_terminal_context(&a).unwrap();
            let (user_b, actor_b) = state.kernel_browser_terminal_context(&b).unwrap();
            assert_eq!(user_a, user_b, "MD-3: terminals share their user profile");
            assert_ne!(
                actor_a, actor_b,
                "MD-3: one terminal must not overwrite another observation or release takeover"
            );
            assert_eq!(
                state.kernel_browser_terminal_context(&retry).unwrap().1,
                actor_a,
                "MD-3: in-connection retry keeps its actor"
            );
            assert_ne!(
                a.caller, b.caller,
                "MD-3: caller-bound retry receipts must distinguish connections"
            );
            assert_eq!(a.caller, retry.caller);
        });
    }

    #[test]
    fn mirror_and_display_requests_are_admitted_without_environment() {
        // MP-08/MP-11: a plain kernel serves the mirror and display; "0" is the kill switch.
        crate::test_support::isolated_env_test!();
        use crate::runtime::command::{KernelCommand, KernelCommandSource};
        use crate::runtime::router::CommandRouter;
        std::env::remove_var("CHARIOX_KERNEL_BROWSER_MIRROR");
        std::env::remove_var("CHARIOX_KERNEL_BROWSER_DISPLAY");
        std::env::set_var(
            "CHARIOX_KERNEL_BROWSER_SCRIPT",
            "/nonexistent/kernel-browser-host.mjs",
        );
        let app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let state = router.runtime_state();
            let request = crate::local::LocalDaemonRequest::KernelBrowser(
                crate::local::KernelBrowserRequest {
                    command: KernelBrowserCommand::State,
                },
            );
            let caller = KernelCommand::from_local_request_with_caller(
                "gate-check",
                KernelCommandSource::LocalCli,
                router
                    .local_terminal_caller(KernelCommandSource::LocalCli, "gate-connection")
                    .await,
                None,
                None,
                &request,
            );
            let refusal = |command| {
                let (state, caller) = (&state, &caller);
                async move {
                    state
                        .kernel_browser_terminal_request(caller, command)
                        .await
                        .err()
                        .map(|error| error.to_string())
                        .unwrap_or_default()
                }
            };
            let mirror = || KernelBrowserCommand::MirrorClose {
                subscription_id: "gate".into(),
                generation: 1,
            };
            let display = || KernelBrowserCommand::DisplayCapture {
                tab_id: "gate".into(),
                generation: 1,
            };
            for command in [mirror(), display()] {
                let error = refusal(command).await;
                assert!(!error.contains("disabled"), "default must admit: {error}");
            }
            std::env::set_var("CHARIOX_KERNEL_BROWSER_MIRROR", "0");
            std::env::set_var("CHARIOX_KERNEL_BROWSER_DISPLAY", "0");
            assert!(refusal(mirror()).await.contains("mirroring disabled"));
            assert!(refusal(display()).await.contains("display disabled"));
        });
    }

    #[test]
    fn mcp_browser_command_errors_explain_safe_fields_without_reflecting_values() {
        // MP-08/MP-10/MP-11: the provider schema lists shared parameters, but
        // each strict command has its own required and accepted fields.
        for (arguments, reason) in [
            (
                serde_json::json!({"command":{"op":"open","url":"https://example.com","generation":1}}),
                "unexpected field generation",
            ),
            (
                serde_json::json!({"command":{"op":"navigate","url":"https://example.com","tab_id":"tab"}}),
                "missing required field generation",
            ),
            (
                serde_json::json!({"command":{"op":"PRIVATE_VALUE"}}),
                "unsupported operation or input kind",
            ),
            (
                serde_json::json!({"command":{"op":"open","url":2}}),
                "invalid parameter type",
            ),
            (
                serde_json::json!({"command":{"op":"open","url":"https://example.com","PRIVATE_FIELD":"PRIVATE_VALUE"}}),
                "unexpected parameter",
            ),
        ] {
            let error = browser_tool_params(arguments).unwrap_err().to_string();
            assert!(
                error.contains(reason),
                "MP-10: missing safe decode reason: {error}"
            );
            assert!(
                !error.contains("PRIVATE"),
                "MP-11: never reflect arbitrary parameters or values"
            );
        }
    }

    #[test]
    fn mcp_upload_uses_the_document_bound_input_lane() {
        let arguments = serde_json::json!({"document_id":"doc","command":{
            "op":"input","tab_id":"tab","generation":1,
            "input":{"kind":"upload","target":"backend:7","path":"report.txt"}
        }});
        let params = browser_tool_params(arguments.clone()).unwrap();
        assert_eq!(params["input"]["kind"], "upload");
        assert_eq!(params["document_id"], "doc");
        assert_eq!(params["focused_agent"], true);
        for extra in ["_upload_roots", "_agent_input"] {
            let mut invalid = arguments.clone();
            invalid["command"][extra] = serde_json::json!(["/"]);
            assert!(browser_tool_params(invalid).is_err());
        }
        let mut invalid = arguments.clone();
        invalid.as_object_mut().unwrap().remove("document_id");
        assert!(browser_tool_params(invalid).is_err());
        let mut invalid = arguments;
        invalid["command"]["input"]["paths"] = serde_json::json!(["other.txt"]);
        assert!(browser_tool_params(invalid).is_err());
    }

    #[test]
    fn browser_tool_params_cases() {
        {
            eprintln!(
                "case: mcp_input_requires_an_observed_document_without_changing_terminal_protocol"
            );
            let input = serde_json::json!({"command":{"op":"input","tab_id":"host-tab-a","generation":1,"input":{"kind":"click","x":1,"y":2}}});
            assert!(browser_tool_params(input.clone()).is_err());
            let mut observed = input;
            observed["document_id"] = serde_json::json!("observed-loader");
            let params = browser_tool_params(observed).unwrap();
            assert_eq!(params["document_id"], "observed-loader");
            assert_eq!(params["focused_agent"], true);
            assert!(browser_tool_params(serde_json::json!({"command":{"op":"state"}})).is_ok());
            assert!(serde_json::from_value::<crate::local::KernelBrowserRequest>(serde_json::json!({"command":{"op":"input","tab_id":"host-tab-a","generation":1,"document_id":"caller-cannot-inject-private-fields","input":{"kind":"click","x":1,"y":2}}})).is_err());
        }
        {
            eprintln!(
                "case: mcp_download_cancel_uses_an_observed_download_without_a_renderer_document"
            );
            let params = browser_tool_params(serde_json::json!({"command":{
                "op":"cancel_download","tab_id":"tab","generation":7,"download_id":"download-a"
            }}))
            .unwrap();
            assert_eq!(params["download_id"], "download-a");
            assert_eq!(params["focused_agent"], true);
            assert!(params.get("document_id").is_none());
            assert!(browser_tool_params(serde_json::json!({"command":{
                "op":"cancel_download","tab_id":"tab","generation":7
            }}))
            .is_err());
        }
        {
            eprintln!("case: provider_tools_cannot_open_a_live_stream");
            // Agents read with state, snapshot and screenshot; a stream is only for a person watching.
            for command in [
                serde_json::json!({"op":"subscribe","tab_id":"host-tab-a","generation":1}),
                serde_json::json!({"op":"poll","subscription_id":"stream","generation":1}),
                serde_json::json!({"op":"unsubscribe","subscription_id":"stream","generation":1}),
            ] {
                assert!(
                    browser_tool_params(serde_json::json!({ "command": command })).is_err(),
                    "an agent opened a live stream: {command}"
                );
            }
        }
        {
            eprintln!("case: mp11_provider_tools_cannot_suspend_or_resume_human_display_leases");
            for op in [
                "display_suspend",
                "display_resume",
                "display_park",
                "display_film",
            ] {
                assert!(browser_tool_params(serde_json::json!({"command":{
                    "op":op,"subscription_id":"human-display","generation":7
                }}))
                .is_err());
            }
        }
    }

    #[test]
    fn row_502_agent_browser_tool_admits_mute_and_rejects_invalid_shape() {
        let params = browser_tool_params(serde_json::json!({
            "command": {"op": "mute", "tab_id": "host-tab-a", "generation": 1, "muted": true}
        }))
        .expect("agent may mute a tab");
        assert_eq!(params["op"], "mute");
        assert_eq!(params["tab_id"], "host-tab-a");
        assert_eq!(params["muted"], true);
        assert!(
            browser_tool_params(serde_json::json!({
                "command": {"op": "mute", "tab_id": "host-tab-a", "generation": 1, "muted": "yes"}
            }))
            .is_err(),
            "non-boolean muted must be rejected"
        );
    }

    #[test]
    fn an_agent_cannot_make_chrome_show_a_tab() {
        // Only a person changes the tab Chrome shows (protocol 986).
        let error = browser_tool_params(
            serde_json::json!({"command":{"op":"show_tab","tab_id":"t","generation":1}}),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("terminal display adapter required"),
            "{error}"
        );
    }

    #[test]
    fn row_1373_callers_cannot_inject_person_tab_or_bring_to_front() {
        for bad in [
            serde_json::json!({"command":{"op":"open","url":"https://wikipedia.org","_bring_to_front":true}}),
            serde_json::json!({"command":{"op":"open","url":"https://wikipedia.org","_person_tab":true}}),
            serde_json::json!({"command":{"op":"navigate","tab_id":"t","generation":1,"url":"https://wikipedia.org","_bring_to_front":true}}),
        ] {
            assert!(
                browser_tool_params(bad.clone()).is_err(),
                "untrusted MCP arguments must not accept private kernel flags: {bad}"
            );
        }

        // Assistant open sets both `_person_tab` and `_bring_to_front`; navigate sets `_person_tab`
        // (and `KernelBrowserHost` promotes `_bring_to_front` only if the tab is person-scoped).
        let mut assistant_open = serde_json::json!({"op":"open","url":"https://wikipedia.org"});
        super::apply_assistant_browser_scope(&mut assistant_open, "open", true);
        assert_eq!(assistant_open["_person_tab"], true);
        assert_eq!(assistant_open["_bring_to_front"], true);

        let mut assistant_nav = serde_json::json!({"op":"navigate","tab_id":"t","generation":1,"url":"https://wikipedia.org"});
        super::apply_assistant_browser_scope(&mut assistant_nav, "navigate", true);
        assert_eq!(assistant_nav["_person_tab"], true);
        assert!(assistant_nav.get("_bring_to_front").is_none());

        // Regular Room agents never receive `_person_tab` or `_bring_to_front` (even if forged in params).
        let mut room_open = serde_json::json!({"op":"open","url":"https://docs.example","_person_tab":true,"_bring_to_front":true});
        super::apply_assistant_browser_scope(&mut room_open, "open", false);
        assert!(room_open.get("_person_tab").is_none());
        assert!(room_open.get("_bring_to_front").is_none());
    }

    #[test]
    fn row_745_agents_cannot_list_or_sign_out_sites() {
        for command in [
            serde_json::json!({"op":"signed_in_sites"}),
            serde_json::json!({"op":"sign_out_site","site":"github.com"}),
        ] {
            let error = browser_tool_params(serde_json::json!({"command": command}))
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("terminal display adapter required"),
                "{error}"
            );
        }
    }

    #[test]
    fn row_745_sign_out_site_validates_hostnames() {
        assert!(super::validate_sign_out_site("github.com").is_ok());
        assert!(super::validate_sign_out_site("127.0.0.1").is_ok());
        assert!(super::validate_sign_out_site("localhost").is_ok());
        for bad in [
            "",
            "   ",
            "https://github.com",
            "github.com/login",
            "github.com?x=1",
            "a..b.com",
            "-bad.com",
            "bad host",
        ] {
            assert!(
                super::validate_sign_out_site(bad).is_err(),
                "expected invalid site: {bad}"
            );
        }
    }

    #[test]
    fn row_2273_caller_context_admits_owner_agent_with_distinct_actor_and_refuses_others() {
        use crate::local::KernelConnectionClass;
        use crate::runtime::command::{ForwardedAgent, KernelCommand, KernelCommandSource};
        use crate::runtime::router::CommandRouter;
        let app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let state = router.runtime_state();
        let owner = router.local_owner_user_id();
        let request =
            crate::local::LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
                command: KernelBrowserCommand::State,
            });

        let mut agent_cmd = KernelCommand::from_local_request_with_source(
            "agent-browser-ctx",
            KernelCommandSource::RelayClient,
            None,
            None,
            &request,
        );
        agent_cmd.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
        agent_cmd.caller.user_id = Some(owner.clone());
        agent_cmd.forwarded_for_agent = Some(ForwardedAgent::OutsideChariox);
        let (user, actor) = state
            .kernel_browser_caller_context(&agent_cmd)
            .expect("admitted owner agent gets browser caller context");
        assert!(actor.starts_with("agent-client:"), "{actor}");
        assert_eq!(user, state.provider_account_authority_owner_user_id(&owner));
        assert!(
            state.kernel_browser_terminal_context(&agent_cmd).is_err(),
            "terminal-only context must remain terminal-only"
        );

        let mut unauth = agent_cmd.clone();
        unauth.forwarded_for_agent = None;
        unauth.caller.caller_id = "revoked-grant".into();
        let err = state.kernel_browser_caller_context(&unauth).unwrap_err();
        assert!(matches!(
            err,
            DaemonError::UserDomainRefused {
                reason: crate::error::UserDomainRefusalReason::NotGranted
            }
        ));
    }

    #[test]
    fn row_2273_owner_agent_dialog_strips_save_password_and_takeover_registers_as_agent() {
        use crate::local::{KernelBrowserDialogAction, KernelConnectionClass};
        use crate::runtime::command::{ForwardedAgent, KernelCommand, KernelCommandSource};
        use crate::runtime::router::CommandRouter;
        let root = crate::test_support::TestTempDir::new("row2273-dialog-takeover");
        let app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let state = router.runtime_state();
            let owner = router.local_owner_user_id();
            let browser_user = state.provider_account_authority_owner_user_id(&owner);
            state.install_kernel_browser_fixture(&browser_user, root.path());
            let dialog_cmd = KernelBrowserCommand::Dialog {
                tab_id: "host-tab-fixture".into(),
                generation: 1,
                document_id: "document".into(),
                dialog_id: "page-alert-1".into(),
                action: KernelBrowserDialogAction::Accept,
                prompt_text: None,
            };
            let request = crate::local::LocalDaemonRequest::KernelBrowser(
                crate::local::KernelBrowserRequest {
                    command: dialog_cmd.clone(),
                },
            );
            let mut agent_cmd = KernelCommand::from_local_request_with_source(
                "agent-dialog-2273",
                KernelCommandSource::RelayClient,
                None,
                None,
                &request,
            );
            agent_cmd.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
            agent_cmd.caller.user_id = Some(owner.clone());
            agent_cmd.forwarded_for_agent = Some(ForwardedAgent::OutsideChariox);

            // Ordinary page/permission dialogs work for owner agents without tripping host.secret
            // save_password handling, and owner-only save_password prompts are stripped from replies.
            let reply = state
                .kernel_browser_terminal_request(&agent_cmd, dialog_cmd)
                .await
                .expect("owner agent must be able to answer ordinary Browser dialogs");
            let dialogs = reply["dialogs"].as_array().expect("dialogs array");
            assert!(
                dialogs.iter().all(|d| d["kind"] != "save_password"),
                "save_password dialogs must be stripped for non-terminal callers: {reply}"
            );
            assert!(
                dialogs.iter().any(|d| d["kind"] == "alert"),
                "ordinary page dialogs stay visible: {reply}"
            );

            // DisplayTakeover registers the owner agent as Agent (not Human), so it never trips
            // `browser actor kind conflict` and receives the normal `browser takeover denied` reply.
            let takeover_err = state
                .kernel_browser_terminal_request(
                    &agent_cmd,
                    KernelBrowserCommand::DisplayTakeover {
                        tab_id: "host-tab-fixture".into(),
                        generation: 1,
                    },
                )
                .await
                .unwrap_err()
                .to_string();
            assert!(
                takeover_err.contains("browser takeover denied"),
                "expected normal agent takeover denial, got: {takeover_err}"
            );
            assert!(
                !takeover_err.contains("actor kind conflict"),
                "owner agent must never be leased as Human: {takeover_err}"
            );
            let actors = state
                .kernel_browser_terminal_request(&agent_cmd, KernelBrowserCommand::DisplayActors)
                .await
                .expect("owner agent can read DisplayActors");
            let (_, actor_id) = state.kernel_browser_caller_context(&agent_cmd).unwrap();
            let listed = actors["actors"].as_array().expect("actors array");
            assert!(
                listed
                    .iter()
                    .any(|a| a["actor_id"] == actor_id && a["kind"] == "agent"),
                "owner agent must be registered with kind=agent, not human: {actors}"
            );
        });
    }
}
