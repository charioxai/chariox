// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The kernel gateway of the LOCAL kernel (External Agents v2).
//!
//! An external agent holding a local grant names a kernel on a request frame;
//! this kernel authorizes the request locally, then forwards it over the relay as
//! a terminal-class client of the target kernel, which stays the authority for
//! its own state. The agent never sees a relay token, key or Cloud credential.
pub mod directory;
pub mod error;
pub mod events;
pub mod events_created;
pub mod hosted;
pub mod identity;
pub mod inventory;
pub mod job_targets;
pub mod join;
pub mod keeper;
pub mod ledger;
pub mod link;
pub mod names;
pub mod origins;
pub mod paired;
pub mod requester_watch;
pub mod retry;
pub mod self_hosted;
pub mod subscription;
pub mod taken_back;
pub mod update_needed;
pub mod write_receipt;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::Mutex;

use crate::local::{LocalDaemonRequest, OnBehalfOf};
use crate::runtime::projection::{
    DaemonConfigProjectionStore, RemoteRelayInventoryProjectionStore,
};
use crate::runtime::state::cloud_sign_in_gate::changes_cloud_sign_in;
use crate::runtime::state::kernel_access::policy::pairs_a_device_or_kernel;
use crate::runtime::state::reach::OWNER_GRANT_PREFIX;
use crate::runtime::state::vault_owner_gate::changes_vault;
use crate::runtime::state::KernelRuntimeState;

use directory::{is_gateway_ready, Directory};
pub use error::GatewayError;
#[cfg(any(test, feature = "test-support"))]
pub use events::Added;
use identity::GatewayIdentity;
use inventory::RelayInventory;
use link::{Link, LinkFailure, LinkParams};
pub use retry::forward_with_retry;
pub use subscription::{ForwardedSubscription, SubscribeRequest};

/// The default time a forwarded request may take before `kernel_request_timeout`.
pub const REQUEST_DEADLINE: Duration = Duration::from_secs(30);
pub const GATEWAY_CLIENT_ID: &str = "agent-gateway";
pub const GRANTS_END_AFTER_REVOKE: Duration = Duration::from_secs(2);
pub static REQUEST_COUNTER: AtomicU64 = AtomicU64::new(1);

/// The grant a forwarded request acts under, as the origin kernel knows it.
/// How often a long wait or a watch asks the target whether it still accepts the gateway.
pub const REVOCATION_PROBE: Duration = Duration::from_secs(4);

/// What the target's popup calls the requesting agent: the provider harness the origin kernel
/// recognised, else the holder's executable name (a version number or `node` says nothing).
pub fn harness_name(grant: &crate::local::KernelAccessGrant) -> String {
    grant.holder_harness.clone().unwrap_or_else(|| {
        std::path::Path::new(&grant.holder_executable)
            .file_name()
            .map_or_else(
                || grant.holder_executable.clone(),
                |name| name.to_string_lossy().into(),
            )
    })
}

pub struct Origin {
    pub grant_id: String,
    pub harness: String,
    /// `KernelCaller.background_work` of the agent's request.
    pub background_work: Option<String>,
}

pub enum ForwardAccess<'a> {
    Granted(Option<&'a crate::local::ControlPlaneMachineTarget>),
    Ended,
}

pub struct KernelGateway {
    pub directory: Directory,
    pub job_targets: job_targets::JobTargets,
    pub config: DaemonConfigProjectionStore,
    pub runtime_state: KernelRuntimeState,
    pub identity: std::sync::Mutex<Option<GatewayIdentity>>,
    pub links: Mutex<HashMap<String, Arc<Link>>>,
    pub ledger: OnceLock<ledger::GatewayLedger>,
    pub keeper: keeper::Keeper,
    pub requester_watch: requester_watch::RequesterWatch,
    pub event_parts: events::EventParts,
    pub hosted: hosted::HostedClient,
    pub paired: Arc<paired::PairedKernels>,
    /// When each paired kernel last answered, for the self-hosted list.
    pub last_answer: std::sync::Mutex<HashMap<String, u64>>,
    #[cfg(any(test, feature = "test-support"))]
    pub test_kernels_override: std::sync::Mutex<Option<Vec<crate::local::GatewayKernel>>>,
}

impl KernelGateway {
    pub fn new(
        runtime_state: KernelRuntimeState,
        config: DaemonConfigProjectionStore,
        projection: RemoteRelayInventoryProjectionStore,
        relay_peer_client: Arc<dyn crate::transport::relay_ports::RelayPeerClientPort>,
    ) -> Self {
        let paired = Arc::new(paired::PairedKernels::new(
            config
                .snapshot()
                .private_runtime_state_root()
                .join("gateway-kernels.json"),
        ));
        let source = Arc::new(RelayInventory {
            config: config.clone(),
            projection,
            relay_peer_client,
        });
        Self {
            directory: Directory::new(source),
            job_targets: Default::default(),
            config,
            runtime_state,
            identity: std::sync::Mutex::new(None),
            links: Mutex::new(HashMap::new()),
            ledger: OnceLock::new(),
            keeper: keeper::Keeper::default(),
            requester_watch: requester_watch::RequesterWatch::default(),
            event_parts: events::EventParts::default(),
            hosted: hosted::HostedClient::new(),
            paired,
            last_answer: std::sync::Mutex::new(HashMap::new()),
            #[cfg(any(test, feature = "test-support"))]
            test_kernels_override: std::sync::Mutex::new(None),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_kernels_override(&self, kernels: Option<Vec<crate::local::GatewayKernel>>) {
        *self
            .test_kernels_override
            .lock()
            .expect("test kernels override poisoned") = kernels;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_kernels_override(&self) -> Option<Vec<crate::local::GatewayKernel>> {
        self.test_kernels_override
            .lock()
            .expect("test kernels override poisoned")
            .clone()
    }

    /// A relay request reached this kernel with `client_public_key`; false when that
    /// key is a gateway the owner revoked here.
    pub fn admit_origin(
        &self,
        client_public_key: &str,
        origin: Option<origins::Named<'_>>,
    ) -> Result<bool, crate::error::DaemonError> {
        origins::admit(
            &origins::path_in(&self.config.snapshot().private_runtime_state_root()),
            client_public_key,
            origin,
            crate::session::unix_epoch_ms(),
        )
    }

    /// The durable ledger a target keeps for requests forwarded to it.
    pub fn ledger(&self) -> &ledger::GatewayLedger {
        self.ledger.get_or_init(|| {
            ledger::GatewayLedger::open(
                self.config
                    .snapshot()
                    .private_runtime_state_root()
                    .join("gateway-ledger.jsonl"),
            )
        })
    }

    /// What this kernel is called to its owner, as the other kernel sees it in `on_behalf_of`.
    pub fn own_name(&self) -> String {
        names::own_name(&self.config.snapshot())
    }

    /// The kernel id `name` means under the rules every forward uses.
    pub async fn resolve_kernel(&self, name: &str) -> Result<String, GatewayError> {
        self.directory
            .resolve(name)
            .await
            .map(|kernel| kernel.kernel_id)
    }

    /// Forwards `request` to `kernel` and returns the target's response value.
    pub async fn forward(
        &self,
        target: &str,
        origin: &Origin,
        command_id: &str,
        request: &LocalDaemonRequest,
        deadline: Duration,
    ) -> Result<Value, GatewayError> {
        self.send(
            target,
            origin,
            command_id,
            request,
            deadline,
            ForwardAccess::Granted(None),
        )
        .await
    }

    /// Attach through the normal grant and encrypted gateway, checking the
    /// connected service's canonical enrollment against fresh relay discovery.
    pub async fn attach_machine(
        &self,
        target: &crate::local::ControlPlaneMachineTarget,
        origin: &Origin,
        command_id: &str,
    ) -> Result<(), GatewayError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(kernel) = crate::runtime::state::stand_in_kernel(&target.kernel_id) {
            return kernel
                .send(
                    command_id.to_owned(),
                    &LocalDaemonRequest::GetDaemonHealth(crate::local::GetDaemonHealthRequest),
                )
                .await
                .map(|_| ());
        }
        self.send(
            &target.kernel_id,
            origin,
            command_id,
            &LocalDaemonRequest::GetDaemonHealth(crate::local::GetDaemonHealthRequest),
            REQUEST_DEADLINE,
            ForwardAccess::Granted(Some(target)),
        )
        .await
        .map(|_| ())
    }

    /// The connected service supplies a private allocation target and its canonical enrollment.
    /// It is addressable only by this exact id, without adding a user machine to any directory.
    pub async fn attach_job_machine(
        &self,
        target: &crate::local::ControlPlaneMachineTarget,
        origin: &Origin,
        command_id: &str,
    ) -> Result<(), GatewayError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(kernel) = crate::runtime::state::stand_in_kernel(&target.kernel_id) {
            return kernel
                .send(
                    command_id.to_owned(),
                    &LocalDaemonRequest::GetDaemonHealth(crate::local::GetDaemonHealthRequest),
                )
                .await
                .map(|_| ());
        }
        self.job_targets.bind(target)?;
        let result = self
            .send(
                &target.kernel_id,
                origin,
                command_id,
                &LocalDaemonRequest::GetDaemonHealth(crate::local::GetDaemonHealthRequest),
                REQUEST_DEADLINE,
                ForwardAccess::Granted(Some(target)),
            )
            .await
            .map(|_| ());
        if result.is_err() {
            self.job_targets.remove(&target.kernel_id);
        }
        result
    }
    pub async fn forget_job_machine(&self, kernel_id: &str) {
        self.job_targets.remove(kernel_id);
        self.links.lock().await.remove(kernel_id);
    }

    /// Reads the receipt of a command `reader` sent under `sent_under`, whose own end does not
    /// matter: `reader`'s access is checked instead.
    pub async fn forward_receipt_read(
        &self,
        target: &str,
        reader: &Origin,
        sent_under: &Origin,
        command_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<Value, GatewayError> {
        self.ensure_access_live(reader, target)?;
        self.send(
            target,
            sent_under,
            command_id,
            request,
            REQUEST_DEADLINE,
            ForwardAccess::Ended,
        )
        .await
    }

    /// Tells `target` that the grant `origin` acted under has ended. The one request
    /// that is sent after its grant is gone, so it checks nothing about the grant.
    pub async fn forward_grant_ended(
        &self,
        target: &str,
        origin: &Origin,
        command_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<Value, GatewayError> {
        self.send(
            target,
            origin,
            command_id,
            request,
            REQUEST_DEADLINE,
            ForwardAccess::Ended,
        )
        .await
    }

    pub async fn send(
        &self,
        target: &str,
        origin: &Origin,
        command_id: &str,
        request: &LocalDaemonRequest,
        deadline: Duration,
        access: ForwardAccess<'_>,
    ) -> Result<Value, GatewayError> {
        let (grant_live, expected) = match access {
            ForwardAccess::Granted(expected) => (true, expected),
            ForwardAccess::Ended => (false, None),
        };
        if grant_live {
            self.ensure_access_live(origin, target)?;
        }
        if let Err(crate::error::DaemonError::RelayTransport {
            code,
            message,
            retryable,
            ..
        }) = self.runtime_state.admit_forwarded_request(origin, request)
        {
            return Err(GatewayError::Remote {
                name: target.into(),
                code,
                message,
                retryable,
            });
        }
        // A running event pump already knows the exact target id. Its link answers
        // four times a second. Only discovery of a new link needs a directory renewal.
        let connected = if matches!(request, LocalDaemonRequest::ListEvents(_))
            && !self.is_self_hosted()
            && self.job_targets.get(target).is_none()
        {
            let links = self.links.lock().await;
            links
                .get(target)
                .filter(|link| link.usable())
                .and_then(|link| {
                    self.directory
                        .live_id(target)
                        .filter(|kernel| link.has_target_key(&kernel.public_key))
                })
        } else {
            None
        };
        let kernel = match connected {
            Some(kernel) => kernel,
            None => self.resolve(target).await?,
        };
        if let Some(expected) = expected {
            validate_machine_target(expected, &kernel)?;
        }
        if grant_live {
            self.ensure_access_live(origin, target)?;
            self.register_for(&origin.grant_id, target).await?;
        }
        let gateway_ready = is_gateway_ready(&kernel);
        if let Some(detail) = directory::incompatibility(&kernel, request) {
            let refusal = GatewayError::Incompatible {
                name: target.into(),
                detail,
            };
            return Err(match self.link_for(target, &kernel).await {
                Ok(link) => update_needed::after_refusal(target, &link, refusal).await,
                Err(_) => refusal,
            });
        }
        let mut envelope = serde_json::json!({"command_id": command_id, "request": request});
        if gateway_ready {
            let own = self.config.snapshot();
            envelope["on_behalf_of"] = serde_json::to_value(on_behalf_of_for_forward(
                &own,
                origin,
                request,
                &kernel,
                &self.runtime_state,
            ))
            .expect("on_behalf_of serializes");
        }
        let plaintext = serde_json::to_vec(&envelope).expect("envelope serializes");
        let plaintext = if directory::reads_framed_plaintext(&kernel) {
            crate::transport::framed_plaintext::frame(&plaintext)
        } else {
            plaintext
        };
        let link = self.link_for(target, &kernel).await?;
        if grant_live {
            self.ensure_access_live(origin, target)?;
        }
        let request_id = format!(
            "gw-{}-{}",
            crate::session::unix_epoch_ms(),
            REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        match self
            .request_keeping_token_fresh(&link, &kernel, target, request_id, &plaintext, deadline)
            .await
        {
            Ok(bytes) => crate::transport::framed_plaintext::open(&bytes)
                .map_err(str::to_owned)
                .and_then(|(json, _)| serde_json::from_slice(&json).map_err(|e| e.to_string()))
                .map_err(|detail| GatewayError::Unreachable {
                    name: target.into(),
                    detail: format!("unreadable answer: {detail}"),
                }),
            Err(failure) => {
                if matches!(&failure, LinkFailure::Relay(error) if is_unreadable_relay_payload(error))
                {
                    self.links.lock().await.remove(&kernel.kernel_id);
                }
                let error = map_failure(target, failure);
                if matches!(error, GatewayError::ConnectionLost { .. }) {
                    if let Some(revoked) = self.revoked_after_loss(target).await {
                        return Err(revoked);
                    }
                }
                Err(update_needed::after_refusal(target, &link, error).await)
            }
        }
    }

    /// A wait that can outlast the relay token (a person answering a popup takes minutes) renews
    /// the token on the open connection first and then before each expiry; a short request does not.
    pub async fn request_keeping_token_fresh(
        &self,
        link: &Link,
        kernel: &chariox_relay::protocol::RelayKernelPresence,
        target: &str,
        request_id: String,
        plaintext: &[u8],
        deadline: Duration,
    ) -> Result<Vec<u8>, LinkFailure> {
        let request = link.request(request_id, plaintext, deadline);
        let ends_at = std::time::Instant::now() + deadline;
        tokio::pin!(request);
        loop {
            let mut due = link.token_renewal_due(subscription::RENEW_EVERY);
            if ends_at <= due {
                // The token outlives this request: nothing to renew.
                return request.await;
            }
            tokio::select! {
                answered = &mut request => return answered,
                _ = tokio::time::sleep_until(due.into()) => {
                    if !self.renew_once(target, kernel, link).await {
                        tracing::warn!(target = %target, "could not renew the relay token of a long wait; it may be cut at expiry");
                        // Retried shortly, still inside the token's last minute and a half.
                        due = std::time::Instant::now() + subscription::RENEW_RETRY_AFTER;
                        tokio::select! {
                            answered = &mut request => return answered,
                            _ = tokio::time::sleep_until(due.into()) => {}
                        }
                    }
                }
            }
        }
    }

    /// Resolving the kernel, registering and opening the link wait on the network; access that
    /// ended meanwhile must not start a request on the target. Checked before and after.
    pub fn ensure_access_live(&self, origin: &Origin, target: &str) -> Result<(), GatewayError> {
        if self
            .runtime_state
            .gateway_origin(&origin.grant_id)
            .is_none()
        {
            return Err(GatewayError::AccessEnded {
                name: target.into(),
            });
        }
        Ok(())
    }

    pub async fn link_for(
        &self,
        target: &str,
        kernel: &chariox_relay::protocol::RelayKernelPresence,
    ) -> Result<Arc<Link>, GatewayError> {
        let mut links = self.links.lock().await;
        let previous = links
            .get(&kernel.kernel_id)
            .filter(|link| link.has_target_key(&kernel.public_key))
            .cloned();
        if let Some(link) = previous.as_ref().filter(|link| link.usable()) {
            return Ok(Arc::clone(link));
        }
        let opened = self.open_link(target, kernel).await;
        let link = link::replacement_or_previous(opened, previous)?;
        links.insert(kernel.kernel_id.clone(), Arc::clone(&link));
        Ok(link)
    }

    /// Asks `target` whether it still accepts this gateway; `Some` with the definitive error when
    /// the owner revoked it there. Any other failure says nothing about acceptance.
    pub async fn unaccepted(&self, target: &str, origin: &Origin) -> Option<GatewayError> {
        let probe =
            LocalDaemonRequest::HeartbeatAttachments(crate::local::HeartbeatAttachmentsRequest {
                attachments: Vec::new(),
            });
        let command_id = format!("gw-probe-{}", crate::session::unix_epoch_ms());
        match self
            .forward(target, origin, &command_id, &probe, REVOCATION_PROBE)
            .await
        {
            Err(error) if error.code() == "kernel_unpaired" => Some(error),
            _ => None,
        }
    }

    /// Resolves with the error as soon as `target` stops accepting this gateway. Used beside a
    /// request or a watch that can wait for minutes: the relay does not cut a self-hosted link
    /// when the owner revokes the gateway, so the origin asks every few seconds.
    pub async fn until_unaccepted(&self, target: &str, origin: &Origin) -> GatewayError {
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + REVOCATION_PROBE,
            REVOCATION_PROBE,
        );
        loop {
            tick.tick().await;
            if let Some(error) = self.unaccepted(target, origin).await {
                return error;
            }
        }
    }

    /// Resolves with `AccessEnded` as soon as the local grant or agent run ends, so an in-flight
    /// forwarded request fails fast instead of hanging until its gateway deadline.
    pub async fn until_local_access_ended(&self, target: &str, origin: &Origin) -> GatewayError {
        let notify = self.runtime_state.kernel_access_ended_notify();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let notified = notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Err(error) = self.ensure_access_live(origin, target) {
                return error;
            }
            tokio::select! {
                _ = notified => {}
                _ = tick.tick() => {}
            }
        }
    }

    /// A revoked gateway finds out because the relay cuts its link. A lost link is therefore
    /// answered by asking for a new one: when the owner revoked the gateway, that says so
    /// definitively instead of leaving a "retry" that can only fail. Otherwise the new link
    /// is ready for the retry.
    pub async fn revoked_after_loss(&self, target: &str) -> Option<GatewayError> {
        let kernel = self.resolve(target).await.ok()?;
        match self.link_for(target, &kernel).await {
            Err(revoked @ GatewayError::GatewayRevoked) => Some(revoked),
            _ => None,
        }
    }

    /// The hosted gateway is listed in the Cloud clients list for as long as an access
    /// grant the user approved uses it; each grant registers it, which also brings back
    /// a gateway the user revoked there while no grant was using it.
    pub async fn register_for(&self, grant_id: &str, target: &str) -> Result<(), GatewayError> {
        let snapshot = self.config.snapshot();
        let machine_name = snapshot.machine_name();
        let Some(profile) = snapshot.cloud_relay else {
            return Ok(());
        };
        let identity = self.identity()?;
        self.hosted
            .ensure_registered(
                &profile,
                GATEWAY_CLIENT_ID,
                &identity.thumbprint,
                grant_id,
                machine_name.as_deref(),
                target,
            )
            .await
    }

    /// A fresh connection to `kernel`. A self-hosted kernel is held to the key
    /// it had when it was paired, whatever the relay announces now.
    pub async fn open_link(
        &self,
        target: &str,
        kernel: &chariox_relay::protocol::RelayKernelPresence,
    ) -> Result<Arc<Link>, GatewayError> {
        let identity = self.identity()?;
        let connection = self.connection(target, kernel, &identity).await?;
        let pinned = match self.config.snapshot().cloud_relay {
            None => self
                .paired
                .find(&kernel.kernel_id)
                .map(|paired| paired.presence.public_key),
            Some(_) => None,
        };
        let link = Link::open(LinkParams {
            relay_url: connection.relay_url,
            auth_token: connection.relay_token,
            target_kernel_id: kernel.kernel_id.clone(),
            target_public_key: Some(pinned.unwrap_or_else(|| kernel.public_key.clone())),
            client_private_key: identity.private_key,
        })
        .await
        .map_err(|failure| map_open_failure(target, failure))?;
        Ok(Arc::new(link))
    }

    pub async fn connection(
        &self,
        target: &str,
        kernel: &chariox_relay::protocol::RelayKernelPresence,
        identity: &GatewayIdentity,
    ) -> Result<crate::local::KernelClientConnection, GatewayError> {
        // A scoped self-hosted relay admits this kernel as a client only with the
        // CLIENT token the person gave when pairing.
        let config = self.config.snapshot();
        if let (None, Some(relay_url), Some(token)) = (
            &config.cloud_relay,
            &config.relay_url,
            self.paired
                .find(&kernel.kernel_id)
                .and_then(|target| target.relay_token),
        ) {
            return Ok(crate::local::KernelClientConnection {
                relay_url: relay_url.clone(),
                relay_token: token,
                target_daemon_id: Some(kernel.kernel_id.clone()),
                target_daemon_alias: kernel.kernel_alias.clone(),
                token_expires_at: None,
                machine_id: Some(kernel.machine_id.clone()),
                kernel_id: Some(kernel.kernel_id.clone()),
            });
        }
        match crate::runtime::cloud_relay_client_tokens::kernel_client_connection(
            &self.runtime_state,
            &self.config,
            kernel,
            Some(GATEWAY_CLIENT_ID.to_string()),
            None,
            Some(identity.thumbprint.clone()),
        )
        .await
        {
            Ok(connection) => Ok(connection),
            Err(error) if hosted::is_revoked(&error) => Err(self.gateway_revoked().await),
            Err(error) => Err(error::cloud_connection_refused(target, &error)),
        }
    }

    /// The owner revoked this kernel's gateway in the Cloud clients list. That ends
    /// every existing agent access identity; a new grant or run may register again.
    pub async fn gateway_revoked(&self) -> GatewayError {
        if self.hosted.revoked().await {
            let hosted = self.hosted.clone();
            let runtime_state = self.runtime_state.clone();
            tokio::spawn(async move {
                // Ending the grants closes the agent's connection, so the answer to the
                // request that found the revoke has to be delivered before they end.
                tokio::time::sleep(GRANTS_END_AFTER_REVOKE).await;
                if let Err(error) =
                    runtime_state.revoke_kernel_access(None, None, "gateway_revoked")
                {
                    tracing::warn!(%error, "could not end agent access grants after the gateway was revoked");
                }
                hosted.reopen().await;
            });
        }
        GatewayError::GatewayRevoked
    }

    pub fn identity(&self) -> Result<GatewayIdentity, GatewayError> {
        let mut identity = self.identity.lock().expect("identity poisoned");
        if let Some(identity) = identity.as_ref() {
            return Ok(identity.clone());
        }
        let created = GatewayIdentity::load_or_create(&self.config.snapshot())?;
        *identity = Some(created.clone());
        Ok(created)
    }
}

/// Opening the link sends nothing to the kernel, so a connect that does not
/// finish is "unreachable", never a request timeout that invites a retry.
pub fn map_open_failure(target: &str, failure: LinkFailure) -> GatewayError {
    match failure {
        LinkFailure::TimedOut => GatewayError::Unreachable {
            name: target.into(),
            detail: "the relay did not complete the connection in time".into(),
        },
        failure => map_failure(target, failure),
    }
}

pub fn map_failure(target: &str, failure: LinkFailure) -> GatewayError {
    let name = target.to_string();
    match failure {
        LinkFailure::Closed => GatewayError::ConnectionLost { name },
        LinkFailure::TimedOut => GatewayError::RequestTimeout { name },
        LinkFailure::IdentityMismatch => GatewayError::Unreachable {
            name,
            detail: "the kernel answered with a different key than the one it registered".into(),
        },
        LinkFailure::Relay(error) => match error.code.as_str() {
            "target_not_connected" => GatewayError::Offline { name },
            // The relay drops a request the target never answered when the target disconnects.
            "target_disconnected" => GatewayError::ConnectionLost { name },
            "authorization_denied" if error.message.contains("unpaired or revoked") => {
                GatewayError::Unpaired { name }
            }
            // The kernel could not decrypt the request: it restarted with another key since
            // this connection pinned the old one. A new connection checks the key again.
            "invalid_request" if is_unreadable_relay_payload(&error) => {
                GatewayError::Unreachable {
                    name,
                    detail: "the kernel could not read the request; it may have restarted with a new key. Retry once".into(),
                }
            }
            "invalid_request" => GatewayError::Incompatible {
                name,
                // Strip the target's decode prefix so the refusal reads cleanly without
                // repeating transport jargon, and bound verbose older-target variant lists.
                detail: error
                    .message
                    .strip_prefix("invalid relay request payload: ")
                    .or_else(|| error.message.strip_prefix("invalid request: "))
                    .unwrap_or(&error.message)
                    .chars()
                    .take(240)
                    .collect(),
            },
            "connect_failed" | "connect_refused" | "empty_response" | "decrypt_failed"
            | "encrypt_failed" => GatewayError::Unreachable {
                name,
                detail: error.message,
            },
            _ => GatewayError::Remote {
                name,
                code: error.code,
                message: error.message,
                retryable: error.retryable,
            },
        },
    }
}

/// True only for pre-JSON relay envelope failures (shape, AEAD decryption with a stale pinned
/// key, or framing) — never for a decoded request refusal.
pub fn is_unreadable_relay_payload(error: &chariox_relay::protocol::RelayError) -> bool {
    if error.code != "invalid_request" {
        return false;
    }
    let Some(rest) = error.message.strip_prefix("invalid relay request payload") else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(detail) = rest.strip_prefix(": ") else {
        return false;
    };
    detail.starts_with("local transport `")
        || detail.starts_with("aead::")
        || detail.starts_with("framed plaintext ")
}

pub fn validate_machine_target(
    expected: &crate::local::ControlPlaneMachineTarget,
    kernel: &chariox_relay::protocol::RelayKernelPresence,
) -> Result<(), GatewayError> {
    if expected.kernel_id != kernel.kernel_id
        || expected.machine_id != kernel.machine_id
        || expected.key_thumbprint
            != crate::runtime::terminal_pairings::public_key_thumbprint(&kernel.public_key)
    {
        return Err(GatewayError::Remote {
            name: expected.kernel_id.clone(),
            code: "control_plane_binding_invalid".into(),
            message: "Machine enrollment and relay discovery disagree; refresh the machine".into(),
            retryable: false,
        });
    }
    Ok(())
}

pub fn on_behalf_of_for_forward(
    own: &crate::config::DaemonConfig,
    origin: &Origin,
    request: &LocalDaemonRequest,
    _kernel: &chariox_relay::protocol::RelayKernelPresence,
    runtime_state: &KernelRuntimeState,
) -> OnBehalfOf {
    // Its own start decides, not the words its agent works on now.
    let for_a_guest = runtime_state.is_work_for_a_guest(origin.background_work.as_deref());
    // For a pairing it says more: that nobody else wrote in that turn either.
    let person_asked = || {
        if pairs_a_device_or_kernel(request) {
            origin.background_work.is_none()
                && runtime_state.reach_only_the_person_asked(&origin.grant_id)
        } else {
            runtime_state.reach_person_asked(&origin.grant_id)
        }
    };
    OnBehalfOf {
        origin_name: Some(names::own_name(own)),
        origin_kernel: own.daemon_id.clone(),
        grant_id: origin.grant_id.clone(),
        harness: origin.harness.clone(),
        assistant: !for_a_guest && runtime_state.reach_is_assistant(&origin.grant_id),
        person_asked: (matches!(
            request,
            LocalDaemonRequest::Call(_)
                | LocalDaemonRequest::GetPersonInbox(_)
                | LocalDaemonRequest::ListInboxCards(_)
                | LocalDaemonRequest::SetAppAgentRule(_)
                | LocalDaemonRequest::Messages(_)
                | LocalDaemonRequest::Device(_)
                | LocalDaemonRequest::RespondToInteraction(_)
        ) || changes_cloud_sign_in(request)
            || changes_vault(request)
            || pairs_a_device_or_kernel(request))
            && !for_a_guest
            && person_asked(),
        // The owner's own grant needs no word: such a request is the owner's.
        owners_consent: (!origin.grant_id.starts_with(OWNER_GRANT_PREFIX))
            .then(|| runtime_state.owners_consent_of(origin)),
        agent_id: runtime_state.agent_of_grant(&origin.grant_id),
    }
}

#[cfg(test)]
pub mod machine_binding_tests {
    use super::*;
    #[test]
    fn control_plane_attachment_rejects_other_machine_kernel_and_key() {
        let kernel = chariox_relay::protocol::RelayKernelPresence {
            kernel_id: "kernel".into(),
            machine_id: "machine".into(),
            machine_alias: None,
            relay_alias: None,
            kernel_alias: None,
            available_providers: vec![],
            provider_accounts: vec![],
            capabilities: vec![],
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "public-key".into(),
            local_protocol: None,
            kernel_started_at_ms: None,
        };
        let expected = crate::local::ControlPlaneMachineTarget {
            kernel_id: kernel.kernel_id.clone(),
            machine_id: kernel.machine_id.clone(),
            relay_realm_id: "realm".into(),
            key_thumbprint: crate::runtime::terminal_pairings::public_key_thumbprint(
                &kernel.public_key,
            ),
            presence: None,
        };
        validate_machine_target(&expected, &kernel).unwrap();
        for field in ["kernel_id", "machine_id", "key_thumbprint"] {
            let mut changed = expected.clone();
            match field {
                "kernel_id" => changed.kernel_id = "other".into(),
                "machine_id" => changed.machine_id = "other".into(),
                _ => changed.key_thumbprint = "b".repeat(64),
            }
            assert_eq!(
                validate_machine_target(&changed, &kernel)
                    .unwrap_err()
                    .code(),
                "control_plane_binding_invalid"
            );
        }
    }
}
