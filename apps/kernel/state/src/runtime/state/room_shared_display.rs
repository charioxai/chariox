//! MP-08/MP-10/MP-11: home owns leases; worker owns the exact Room producer.
pub mod timing;
pub mod worker;
use super::room_display::RoomDisplayAdmission;
use super::*;
use crate::runtime::command::KernelCaller;
use crate::slice::{
    RoomDisplayBinding, RoomDisplayOffer, SliceDisplayEndpoint, SliceDisplayEndpointAccess,
    SliceDisplayEndpointKind,
};
use crate::transport::room_shared_display::{
    RoomDisplayAudience, RoomDisplayCommand, RoomDisplayResult, RoomDisplayTarget,
    SealedRoomDisplayFrame,
};
#[derive(Clone, Default)]
pub struct RoomDisplayLeases {
    pub home: Arc<std::sync::Mutex<BTreeMap<String, Arc<Mutex<RoomDisplayLease>>>>>,
    pub worker: Arc<std::sync::Mutex<BTreeMap<String, Arc<Mutex<WorkerLease>>>>>,
}
pub struct RoomDisplayLease {
    pub caller: KernelCaller,
    pub session_id: String,
    pub attachment_id: String,
    pub slice_id: String,
    pub viewer_public_key: String,
    pub binding: RoomDisplayBinding,
    pub worker_public_key: String,
    pub used: Instant,
}
pub struct WorkerLease {
    pub home: String,
    pub home_key: String,
    pub session_id: String,
    pub slice_id: String,
    pub viewer_public_key: String,
    pub binding: RoomDisplayBinding,
    pub viewport: crate::session::CanonicalViewport,
    pub used: Instant,
}
impl RoomDisplayLeases {
    /// Every viewer opens a new display; its worker retires the old one when no frame is asked for.
    pub fn end_home(&self) {
        self.home
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }
}
pub fn error() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "Room shared display",
        message: "Room display lease or binding is unavailable".into(),
    }
}
/// MP-11: only the Room owner's display open drives the shared browser
/// (acquire + viewport reconcile); an invited viewer watches read-only.
pub fn room_display_prelude(
    audience: RoomDisplayAudience,
    viewport: &crate::session::CanonicalViewport,
    browser_bar_visible: bool,
) -> Vec<crate::transport::room_browser_controller::RoomBrowserControllerCommand> {
    use crate::transport::room_browser_controller::RoomBrowserControllerCommand as Command;
    match audience {
        RoomDisplayAudience::Owner => vec![
            Command::Acquire,
            Command::Reconcile {
                viewport: viewport.clone(),
                browser_bar_visible,
            },
        ],
        RoomDisplayAudience::Viewer => Vec::new(),
    }
}
impl KernelRuntimeState {
    pub fn room_display_audience(
        &self,
        caller: &KernelCaller,
        session_id: &str,
    ) -> Result<RoomDisplayAudience, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let user = caller.user_id.as_deref().or_else(|| {
            matches!(
                caller.caller_kind,
                crate::runtime::command::KernelCallerKind::LocalClient
            )
            .then_some(crate::session::DEFAULT_LOCAL_USER_ID)
        });
        Ok(if user == Some(session.owner_user_id()) {
            RoomDisplayAudience::Owner
        } else {
            RoomDisplayAudience::Viewer
        })
    }
    pub fn is_room_display(&self, id: &str) -> bool {
        self.owned
            .room_display_leases
            .home
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id)
    }
    pub async fn open_room_shared_display(
        &self,
        caller: &KernelCaller,
        request: crate::local::GetSliceDisplayEndpointRequest,
    ) -> Result<SliceDisplayEndpoint, DaemonError> {
        let session = request.session_id.as_deref().ok_or_else(error)?;
        let attachment = request.attachment_id.as_deref().ok_or_else(error)?;
        let viewer = request.viewer_public_key.as_deref().ok_or_else(error)?;
        let mut offer = request.shared_display.ok_or_else(error)?;
        if offer.codecs.is_empty()
            || offer.codecs.len() > 8
            || offer.codecs.iter().any(|codec| codec.len() > 64)
            || !(500000..=20000000).contains(&offer.bitrate)
            || ![1, 2].contains(&offer.device_scale_factor)
            || offer
                .resume_hint
                .as_ref()
                .is_some_and(|hint| hint.len() > 128)
        {
            return Err(error());
        }
        self.admit_room_display_codecs(&mut offer.codecs)?;

        if let Some(hint) = &offer.resume_hint {
            let lease = self.home_display_lease(hint)?;
            let mut lease = lease.lock().await;
            let (slice, mut guard) = self
                .admit_room_display(
                    caller,
                    RoomDisplayAdmission {
                        session_id: session,
                        attachment_id: attachment,
                        viewer_public_key: viewer,
                        slice_ref: &request.slice_ref,
                    },
                    true,
                    None,
                )
                .await?;
            if lease.session_id != session
                || lease.attachment_id != attachment
                || lease.slice_id != slice.id
                || lease.caller.user_id != caller.user_id
                || lease.caller.client_id != caller.client_id
            {
                return Err(error());
            }
            // Admission pins the newly authenticated viewer key before the worker resumes.
            // Existing keys may resume; key changes require a fresh lease and producer.
            if lease.viewer_public_key != viewer {
                return Err(error());
            }
            guard.release_queue();
            self.resume_room_display(&mut lease, hint, &slice, false)
                .await?;
            return self.room_display_endpoint(&slice, &lease);
        }
        let (slice, mut guard) = self
            .admit_room_display(
                caller,
                RoomDisplayAdmission {
                    session_id: session,
                    attachment_id: attachment,
                    viewer_public_key: viewer,
                    slice_ref: &request.slice_ref,
                },
                false,
                None,
            )
            .await?;
        guard.release_queue();
        let id = format!("room-display-{:032x}", rand::random::<u128>());
        let room = self
            .room_environment_snapshot(session)
            .map_err(|_| error())?;
        let viewport = room.viewport;
        // Resolve the worker's existing native surface through its ordinary Room
        // observation protocol. It remains the same desktop Room Actions drive.
        let audience = self.room_display_audience(caller, session)?;
        for command in room_display_prelude(audience, &viewport, room.browser_bar_visible) {
            match self
                .room_bound_display_peer(
                    &slice,
                    RelayPeerRequest::RoomBrowserController {
                        session_id: session.into(),
                        slice_id: slice.id.clone(),
                        command,
                    },
                )
                .await?
            {
                RelayPeerResponse::RoomBrowserController {
                    session_id,
                    slice_id,
                    ..
                } if session_id == session && slice_id == slice.id => {}
                _ => return Err(error()),
            }
        }
        let observed = self
            .room_bound_display_peer(
                &slice,
                RelayPeerRequest::ObserveRoomComputer {
                    session_id: session.into(),
                    slice_id: slice.id.clone(),
                    call:
                        crate::transport::relay_peer::RemoteRoomComputerObservationCall::Snapshot {
                            observer: id.clone(),
                        },
                },
            )
            .await?;
        let target = match observed {
            RelayPeerResponse::RoomComputerObserved {
                session_id,
                slice_id,
                result,
            } if session_id == session && slice_id == slice.id => {
                let surface_id = result.0.payload["surface_id"]
                    .as_str()
                    .ok_or_else(error)?
                    .to_owned();
                let generation = result.0.payload["generation"]
                    .as_str()
                    .ok_or_else(error)?
                    .to_owned();
                if surface_id != format!("slice:{}", slice.id) || generation.is_empty() {
                    return Err(error());
                }
                RoomDisplayTarget::Desktop {
                    surface_id,
                    generation,
                }
            }
            _ => return Err(error()),
        };
        let response = self
            .room_display_peer(
                &slice,
                RelayPeerRequest::OpenRoomSharedDisplay {
                    session_id: session.into(),
                    slice_id: slice.id.clone(),
                    lease_id: id.clone(),
                    viewer_public_key: viewer.into(),
                    audience,
                    offer,
                    viewport,
                    target,
                },
            )
            .await?;
        let RoomDisplayResult::Opened {
            binding,
            peer_public_key,
        } = response
        else {
            return Err(error());
        };
        if binding.subscription_id != id {
            return Err(error());
        }
        let lease = RoomDisplayLease {
            caller: caller.clone(),
            session_id: session.into(),
            attachment_id: attachment.into(),
            slice_id: slice.id.clone(),
            viewer_public_key: viewer.into(),
            binding,
            worker_public_key: peer_public_key,
            used: Instant::now(),
        };
        let endpoint = self.room_display_endpoint(&slice, &lease)?;
        let lease_codec = lease.binding.codec.clone();
        let mut leases = self
            .owned
            .room_display_leases
            .home
            .lock()
            .map_err(|_| error())?;
        leases.retain(|_, lease| {
            lease
                .try_lock()
                .map_or(true, |lease| lease.used.elapsed() < Duration::from_secs(60))
        });
        if leases.len() >= 32 || !self.admits_codec(&lease_codec) {
            return Err(error());
        }
        leases.insert(id, Arc::new(Mutex::new(lease)));
        Ok(endpoint)
    }
    pub fn home_display_lease(
        &self,
        id: &str,
    ) -> Result<Arc<Mutex<RoomDisplayLease>>, DaemonError> {
        self.owned
            .room_display_leases
            .home
            .lock()
            .map_err(|_| error())?
            .get(id)
            .cloned()
            .ok_or_else(error)
    }
    pub async fn room_display_peer(
        &self,
        slice: &crate::slice::SliceRecord,
        request: RelayPeerRequest,
    ) -> Result<RoomDisplayResult, DaemonError> {
        let expected_session = match &request {
            RelayPeerRequest::OpenRoomSharedDisplay { session_id, .. }
            | RelayPeerRequest::RoomSharedDisplay { session_id, .. } => session_id.clone(),
            _ => return Err(error()),
        };
        let result = self.room_bound_display_peer(slice, request).await?;
        match result {
            RelayPeerResponse::RoomSharedDisplay {
                session_id,
                slice_id,
                result,
            } if session_id == expected_session
                && slice_id == slice.id
                && self
                    .room_environment_slice(&session_id)?
                    .is_some_and(|bound| bound.slice_id == slice.id) =>
            {
                Ok(result)
            }
            _ => Err(error()),
        }
    }
    pub async fn room_bound_display_peer(
        &self,
        slice: &crate::slice::SliceRecord,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let config = self.owned.config_projection.snapshot();
        let config = config.slice_relay_override(slice).unwrap_or(config);
        let target = ClientTarget {
            daemon_id: slice.worker_kernel_id.clone(),
            daemon_alias: slice
                .worker_kernel_id
                .is_none()
                .then(|| slice.worker_kernel_ref.clone()),
        };
        self.send_room_slice_peer_request(&config, target, request, Duration::from_secs(15))
            .await
    }
    pub fn room_display_endpoint(
        &self,
        slice: &crate::slice::SliceRecord,
        lease: &RoomDisplayLease,
    ) -> Result<SliceDisplayEndpoint, DaemonError> {
        let config = self.owned.config_projection.snapshot();
        Ok(SliceDisplayEndpoint {
            slice_id: slice.id.clone(),
            kind: SliceDisplayEndpointKind::Shared,
            url: config.relay_url.ok_or_else(error)?,
            access: SliceDisplayEndpointAccess::Tunnel,
            expires_at_ms: Some(crate::session::unix_epoch_ms() + 60000),
            capabilities: vec!["view".into(), "encrypted".into(), "CXD1".into()],
            stream_protocol: Some("CXD1".into()),
            stream_id: Some(lease.binding.subscription_id.clone()),
            peer_public_key: Some(lease.worker_public_key.clone()),
            shared_display: Some(lease.binding.clone()),
        })
    }
    pub async fn resume_room_display(
        &self,
        lease: &mut RoomDisplayLease,
        id: &str,
        slice: &crate::slice::SliceRecord,
        attach: bool,
    ) -> Result<RoomDisplayBinding, DaemonError> {
        let result = self
            .room_display_peer(
                slice,
                RelayPeerRequest::RoomSharedDisplay {
                    session_id: lease.session_id.clone(),
                    slice_id: lease.slice_id.clone(),
                    lease_id: id.into(),
                    command: if attach {
                        RoomDisplayCommand::ResumeAttach {}
                    } else {
                        RoomDisplayCommand::Resume {}
                    },
                },
            )
            .await?;
        let RoomDisplayResult::Updated { binding } = result else {
            return Err(error());
        };
        if binding.subscription_id == id || binding.source != lease.binding.source {
            return Err(error());
        }
        lease.binding = binding.clone();
        lease.used = Instant::now();
        let mut leases = self
            .owned
            .room_display_leases
            .home
            .lock()
            .map_err(|_| error())?;
        let current = leases.remove(id).ok_or_else(error)?;
        leases.insert(binding.subscription_id.clone(), current);
        Ok(binding)
    }
    pub async fn room_display_control(
        &self,
        caller: &KernelCaller,
        id: &str,
        generation: u64,
        command: RoomDisplayCommand,
    ) -> Result<serde_json::Value, DaemonError> {
        let timing = if matches!(
            &command,
            RoomDisplayCommand::Resume {} | RoomDisplayCommand::ResumeAttach {}
        ) {
            timing::ResumeTiming::start()
        } else {
            None
        };
        if let Some(timing) = &timing {
            timing.mark("entered");
        }
        let lease = self.home_display_lease(id)?;
        let mut lease = lease.lock().await;
        if let Some(timing) = &timing {
            timing.mark("lease_acquired");
        }
        if lease.binding.generation != generation || lease.used.elapsed() >= Duration::from_secs(60)
        {
            return Err(error());
        }
        let (slice, mut guard) = self
            .admit_room_display(
                caller,
                RoomDisplayAdmission {
                    session_id: &lease.session_id,
                    attachment_id: &lease.attachment_id,
                    viewer_public_key: &lease.viewer_public_key,
                    slice_ref: &lease.slice_id,
                },
                matches!(
                    command,
                    RoomDisplayCommand::Resume {} | RoomDisplayCommand::ResumeAttach {}
                ),
                timing.as_ref(),
            )
            .await?;
        guard.release_queue();
        if let Some(timing) = &timing {
            timing.mark("admitted");
        }
        if matches!(
            command,
            RoomDisplayCommand::Resume {} | RoomDisplayCommand::ResumeAttach {}
        ) {
            let attach = matches!(command, RoomDisplayCommand::ResumeAttach {});
            let resumed = self
                .resume_room_display(&mut lease, id, &slice, attach)
                .await;
            if let Some(timing) = &timing {
                timing.mark("peer_returned");
            }
            return serde_json::to_value(resumed?).map_err(|_| error());
        }
        let close = matches!(command, RoomDisplayCommand::Close {});
        let result = self
            .room_display_peer(
                &slice,
                RelayPeerRequest::RoomSharedDisplay {
                    session_id: lease.session_id.clone(),
                    slice_id: lease.slice_id.clone(),
                    lease_id: id.into(),
                    command,
                },
            )
            .await?;
        if !matches!(result, RoomDisplayResult::Settled {}) {
            return Err(error());
        }
        lease.used = Instant::now();
        if close {
            self.owned
                .room_display_leases
                .home
                .lock()
                .map_err(|_| error())?
                .remove(id);
        }
        Ok(serde_json::json!({"generation":generation,"attached":true}))
    }
    pub async fn room_display_frame(
        &self,
        caller: &KernelCaller,
        id: &str,
        generation: u64,
        after_sequence: u64,
        reset: bool,
        congested: bool,
    ) -> Result<Option<SealedRoomDisplayFrame>, DaemonError> {
        let lease = self.home_display_lease(id)?;
        let mut lease = lease.lock().await;
        if lease.binding.generation != generation || lease.used.elapsed() >= Duration::from_secs(60)
        {
            return Err(error());
        }
        let (slice, _guard) = self
            .admit_room_display(
                caller,
                RoomDisplayAdmission {
                    session_id: &lease.session_id,
                    attachment_id: &lease.attachment_id,
                    viewer_public_key: &lease.viewer_public_key,
                    slice_ref: &lease.slice_id,
                },
                true,
                None,
            )
            .await?;
        let result = self
            .room_display_peer(
                &slice,
                RelayPeerRequest::RoomSharedDisplay {
                    session_id: lease.session_id.clone(),
                    slice_id: lease.slice_id.clone(),
                    lease_id: id.into(),
                    command: RoomDisplayCommand::Capture {
                        after_sequence,
                        reset,
                        congested,
                    },
                },
            )
            .await?;
        let RoomDisplayResult::Frame { frame } = result else {
            return Err(error());
        };
        lease.used = Instant::now();
        Ok(frame)
    }
}
