//! Kernel names to live kernels, kept current from the inventory source.
use futures_util::future::{BoxFuture, FutureExt, Shared};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chariox_relay::protocol::RelayKernelPresence;

use super::error::GatewayError;
use super::inventory::{InventorySource, UpdateNeededKernel};
use super::names;
use crate::local::{GatewayKernel, GatewayKernelStatus, GatewayKernelUpdate};

/// The capability a kernel advertises when it enforces `on_behalf_of`.
const GATEWAY_CAPABILITY: &str = "kernel_gateway_v1";
const REFRESH_TIMEOUT: Duration = Duration::from_secs(10);
/// How old the list may be when `chariox kernels` shows it.
const LISTING_MAX_AGE_MS: u64 = 1_000;

struct Seen {
    kernel: RelayKernelPresence,
    last_seen_ms: u64,
    online: bool,
}

type Renewal = Shared<BoxFuture<'static, Result<(), GatewayError>>>;

#[derive(Default)]
struct Renewals {
    pass: Option<Renewal>,
    last_log: Option<tokio::time::Instant>,
    starters: BTreeMap<&'static str, u64>,
}

impl Renewals {
    fn record_start(&mut self, source: &'static str) {
        *self.starters.entry(source).or_default() += 1;
        let now = tokio::time::Instant::now();
        if self
            .last_log
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(60))
        {
            return;
        }
        crate::logging::info_with_fields(
            "daemon.relay_discovery",
            "Gateway kernel list refresh",
            serde_json::json!({
                "source": source,
                "count": self.starters.values().sum::<u64>(),
                "by_source": self.starters,
            }),
        );
        self.starters.clear();
        self.last_log = Some(now);
    }
}

pub struct Directory {
    source: Arc<dyn InventorySource>,
    seen: Mutex<BTreeMap<String, Seen>>,
    /// Kernels the relay refused for their age: listed, never routed to. Only their machine, id
    /// and protocol are known.
    refused: Mutex<BTreeMap<String, Seen>>,
    renewal: Mutex<Renewals>,
}

impl Directory {
    pub fn new(source: Arc<dyn InventorySource>) -> Self {
        Self {
            source,
            seen: Mutex::new(BTreeMap::new()),
            refused: Mutex::new(BTreeMap::new()),
            renewal: Mutex::default(),
        }
    }

    pub async fn kernels(&self) -> Result<Vec<GatewayKernel>, GatewayError> {
        // The list is shown as the truth, so it is renewed unless it was taken a moment ago.
        let mut limited = None;
        if !self.source.refreshed_within(LISTING_MAX_AGE_MS) {
            match self.renew("list").await {
                Err(error @ GatewayError::DirectoryLimited { .. }) => limited = Some(error),
                result => result?,
            }
        }
        self.merge();
        let via = self.source.via();
        let seen = self.seen.lock().expect("directory poisoned");
        let refused = self.refused.lock().expect("directory poisoned");
        let now_ms = crate::session::unix_epoch_ms();
        // A cached route is still worth trying during a limit. It does not confirm presence.
        let online = |seen: &Seen| seen.online && limited.is_none();
        let listed = names::grouped(
            seen.values()
                .chain(refused.values())
                .filter(|seen| {
                    online(seen)
                        || crate::runtime::machine_presence::still_reconnecting(
                            seen.last_seen_ms,
                            now_ms,
                        )
                })
                .map(|seen| GatewayKernel {
                    name: names::display_name(&seen.kernel),
                    label: names::label(&seen.kernel),
                    kernel_id: seen.kernel.kernel_id.clone(),
                    machine_id: seen.kernel.machine_id.clone(),
                    machine_alias: seen.kernel.machine_alias.clone(),
                    status: if online(seen) {
                        GatewayKernelStatus::Online
                    } else {
                        GatewayKernelStatus::Offline
                    },
                    last_seen_ms: seen.last_seen_ms,
                    gateway_ready: is_gateway_ready(&seen.kernel),
                    via,
                    protocol: seen.kernel.local_protocol,
                    update: super::update_needed::update_state(seen.kernel.local_protocol),
                    approved_by: None,
                })
                .collect(),
        );
        // A recently disconnected kernel is still displayed even if the live source is empty.
        if listed.is_empty() {
            if let Some(error) = limited {
                return Err(error);
            }
        }
        Ok(listed)
    }

    /// The one kernel `name` means; unknown and ambiguous are errors. Offline is the relay's answer.
    pub async fn resolve(&self, name: &str) -> Result<RelayKernelPresence, GatewayError> {
        // A request is not held for the kernel list: a kernel the list shows live, or any
        // kernel an earlier list showed asked for by its id, is used at once and the list is
        // renewed behind the request, however old that list is. The list (relay presence and
        // Cloud status, sampled) can lag a kernel that answers; the relay knows whether the
        // kernel is connected now and answers `not_connected` at once when it is not. A name no
        // list showed, or no list at all, asks for a fresh list before answering.
        self.merge();
        match self.lookup_known(name) {
            Ok(kernel) if kernel.kernel_id == name || self.is_live(&kernel.kernel_id) => {
                if !self.source.is_fresh() {
                    drop(self.renew("forward"));
                }
                return Ok(kernel);
            }
            // The relay gives a machine's names to its kernels in registration order, so a name
            // only a kernel that left the list carries may now belong to another one: a fresh
            // list decides, even one taken a moment ago: the name may have moved since. When the
            // list cannot be renewed, the kernel it named is still asked.
            Ok(_) => {
                let _ = self.renew("departed_name").await;
                self.merge();
            }
            Err(_) => self.refresh().await?,
        }
        self.lookup_known(name).map_err(|error| match error {
            GatewayError::Unknown { .. } => self.refused_refusal(name).unwrap_or(error),
            other => other,
        })
    }

    pub(super) fn live_id(&self, id: &str) -> Option<RelayKernelPresence> {
        self.source
            .kernels()
            .into_iter()
            .find(|k| k.kernel_id == id)
    }

    /// The one kernel `name` means, live or not; unknown and ambiguous are errors.
    fn lookup_known(&self, name: &str) -> Result<RelayKernelPresence, GatewayError> {
        let seen = self.seen.lock().expect("directory poisoned");
        let known: Vec<&RelayKernelPresence> = seen.values().map(|seen| &seen.kernel).collect();
        names::find(&known, name).cloned()
    }

    /// A name that only a kernel the relay refused for its age carries: say why it cannot be used,
    /// as the refusal of any too-old target does, instead of "unknown" for a kernel the list shows.
    fn refused_refusal(&self, name: &str) -> Option<GatewayError> {
        let refused = self.refused.lock().expect("directory poisoned");
        let known: Vec<&RelayKernelPresence> = refused.values().map(|seen| &seen.kernel).collect();
        let kernel = match names::find(&known, name) {
            Ok(kernel) => kernel,
            Err(error @ GatewayError::Ambiguous { .. }) => return Some(error),
            Err(_) => return None,
        };
        Some(match kernel.local_protocol {
            Some(kernel_protocol)
                if super::update_needed::update_state(Some(kernel_protocol))
                    == GatewayKernelUpdate::UpdateNeeded =>
            {
                GatewayError::UpdateNeeded {
                    name: name.into(),
                    kernel_protocol,
                    needed_protocol: super::update_needed::MINIMUM_TARGET_PROTOCOL,
                }
            }
            _ => GatewayError::Offline { name: name.into() },
        })
    }

    fn is_live(&self, kernel_id: &str) -> bool {
        let seen = self.seen.lock().expect("directory poisoned");
        seen.get(kernel_id).is_some_and(|seen| seen.online)
    }

    pub fn known_kernel_id(&self, name: &str) -> Option<String> {
        self.lookup_known(name).ok().map(|kernel| kernel.kernel_id)
    }

    /// Listings, background routing and departed names share the same pass.
    /// The directory drives it to completion even if the initiating request goes away.
    fn renew(&self, starter: &'static str) -> Renewal {
        let mut current = self.renewal.lock().expect("directory poisoned");
        if let Some(pass) = current.pass.as_ref() {
            match pass.peek() {
                None => return pass.clone(),
                Some(Err(GatewayError::DirectoryLimited { retry_at }))
                    if *retry_at > tokio::time::Instant::now() =>
                {
                    return pass.clone()
                }
                _ => {}
            }
        }
        current.record_start(starter);
        let source = self.source.clone();
        let pass = async move { refresh_source(source.as_ref()).await }
            .boxed()
            .shared();
        tokio::spawn(pass.clone());
        current.pass = Some(pass.clone());
        pass
    }

    async fn refresh(&self) -> Result<(), GatewayError> {
        if !self.source.is_fresh() {
            self.renew("unknown_name").await?;
        }
        self.merge();
        Ok(())
    }

    /// Reading the same snapshot again must not extend the reconnect window.
    fn merge(&self) {
        let now = crate::session::unix_epoch_ms();
        let refreshed = self.source.refreshed_at_ms();
        let sighting = |previous: Option<&Seen>| {
            refreshed
                .or_else(|| previous.map(|entry| entry.last_seen_ms))
                .unwrap_or(now)
                .min(now)
        };
        let live = self.source.kernels();
        let linked = self.source.linked_kernels();
        let mut seen = self.seen.lock().expect("directory poisoned");
        for seen in seen.values_mut() {
            seen.online = false;
        }
        for kernel in live {
            let last_seen_ms = sighting(seen.get(&kernel.kernel_id));
            seen.insert(
                kernel.kernel_id.clone(),
                Seen {
                    kernel,
                    last_seen_ms,
                    online: true,
                },
            );
        }
        if let Some(linked) = linked.as_ref() {
            seen.retain(|id, entry| entry.online || linked.contains(id));
        }
        let mut refused = self.refused.lock().expect("directory poisoned");
        // A kernel that updated and registered is live, not refused.
        refused.retain(|id, refused| {
            !seen.get(id).is_some_and(|seen| seen.online)
                && linked.as_ref().is_none_or(|linked| linked.contains(id))
                && crate::runtime::machine_presence::still_reconnecting(refused.last_seen_ms, now)
        });
        for kernel in self.source.update_needed_kernels() {
            if seen.get(&kernel.kernel_id).is_some_and(|seen| seen.online) {
                continue;
            }
            if linked
                .as_ref()
                .is_some_and(|linked| !linked.contains(&kernel.kernel_id))
            {
                continue;
            }
            // One entry per kernel: the refusal is the newer word than an earlier live sighting.
            seen.remove(&kernel.kernel_id);
            let last_seen_ms = sighting(refused.get(&kernel.kernel_id));
            if !crate::runtime::machine_presence::still_reconnecting(last_seen_ms, now) {
                continue;
            }
            refused.insert(
                kernel.kernel_id.clone(),
                Seen {
                    kernel: stub(&kernel),
                    last_seen_ms,
                    online: false,
                },
            );
        }
    }
}

async fn refresh_source(source: &dyn InventorySource) -> Result<(), GatewayError> {
    tokio::time::timeout(REFRESH_TIMEOUT, source.refresh())
        .await
        .map_err(|_| unreachable_inventory("the kernel list did not refresh in time".into()))?
        .map_err(|error| {
            if let crate::error::DaemonError::CloudDiscoveryLimited { seconds } = error {
                return GatewayError::DirectoryLimited {
                    retry_at: tokio::time::Instant::now() + Duration::from_secs(seconds),
                };
            }
            unreachable_inventory(super::error::plain_cause(
                "the relay did not answer the request for the kernel list",
                &error,
            ))
        })
}

/// What the list knows of a kernel the relay refused: where it is and the protocol it reported.
fn stub(kernel: &UpdateNeededKernel) -> RelayKernelPresence {
    RelayKernelPresence {
        kernel_id: kernel.kernel_id.clone(),
        machine_id: kernel.machine_id.clone(),
        machine_alias: kernel.machine_alias.clone(),
        relay_alias: None,
        kernel_alias: None,
        available_providers: Vec::new(),
        provider_accounts: Vec::new(),
        capabilities: Vec::new(),
        accepting_remote_leases: false,
        leased_agent_count: 0,
        local_session_count: 0,
        public_key: String::new(),
        local_protocol: kernel.protocol,
        kernel_started_at_ms: None,
    }
}

fn unreachable_inventory(detail: String) -> GatewayError {
    GatewayError::ListUnavailable { detail }
}

pub fn is_gateway_ready(kernel: &RelayKernelPresence) -> bool {
    advertises(kernel, GATEWAY_CAPABILITY)
}

/// A kernel that reads a request's bytes as bytes (`framed_plaintext`) says so; an older one
/// reads only JSON, so a request to it keeps its bytes in base64.
pub fn reads_framed_plaintext(kernel: &RelayKernelPresence) -> bool {
    advertises(kernel, crate::transport::framed_plaintext::CAPABILITY)
}

pub fn reads_person_asked(kernel: &RelayKernelPresence) -> bool {
    advertises(kernel, crate::local::PERSON_ASKED_CAPABILITY)
}

/// A kernel that runs the Room terminal service says so; an older one would only answer
/// that it cannot read the request.
const ROOM_TERMINAL_CAPABILITY: &str = "room_terminal_v1";
const KERNEL_TERMINAL_CAPABILITY: &str = "kernel_terminal_v1";

fn advertises(kernel: &RelayKernelPresence, capability: &str) -> bool {
    kernel.capabilities.iter().any(|value| value == capability)
}

/// The local protocol that introduced `GetGatewayCommandStatus`. An older target answers the request as an unknown
/// one, so it is refused here with the update-the-target message. Renumber it with the protocol bump of that request.
const GATEWAY_COMMAND_STATUS_PROTOCOL: u32 = 1017;

/// Why this request cannot go to this kernel, in words that say what to do, or `None`.
pub fn incompatibility(
    kernel: &RelayKernelPresence,
    request: &crate::local::LocalDaemonRequest,
) -> Option<String> {
    use crate::local::LocalDaemonRequest;
    match request {
        LocalDaemonRequest::GetGatewayCommandStatus(_)
            if !is_gateway_ready(kernel)
                || kernel
                    .local_protocol
                    .is_none_or(|version| version < GATEWAY_COMMAND_STATUS_PROTOCOL) =>
        {
            Some("it predates command status lookup; update the target kernel".into())
        }
        LocalDaemonRequest::RespondToInteraction(_) if !is_gateway_ready(kernel) => Some(format!(
            "it predates the {GATEWAY_CAPABILITY} contract that classifies approvals itself"
        )),
        // A kernel without the gateway contract keeps no durable receipt, so a retry after a
        // crash could run the request twice: only requests that may simply run again go there.
        _ if !is_gateway_ready(kernel) && !super::ledger::is_repeatable(request) => Some(format!(
            "it predates the {GATEWAY_CAPABILITY} contract whose durable receipts make a retry safe"
        )),
        LocalDaemonRequest::RunCommand(_) if !advertises(kernel, "run_command_v1") => Some(
            "it does not support binary command execution; update the target kernel".to_string(),
        ),
        LocalDaemonRequest::RoomTerminal(_) if !advertises(kernel, ROOM_TERMINAL_CAPABILITY) => {
            Some("it predates Room terminals".into())
        }
        LocalDaemonRequest::KernelTerminal(_)
            if !advertises(kernel, KERNEL_TERMINAL_CAPABILITY) =>
        {
            Some("it predates the kernel's own terminals; update the target kernel".into())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{GatewayKernelUpdate, GatewayKernelVia};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::Ordering;

    struct Fixed(Mutex<Vec<RelayKernelPresence>>);

    impl InventorySource for Fixed {
        fn via(&self) -> GatewayKernelVia {
            GatewayKernelVia::Hosted
        }
        fn kernels(&self) -> Vec<RelayKernelPresence> {
            self.0.lock().unwrap().clone()
        }
        fn is_fresh(&self) -> bool {
            true
        }
        fn refreshed_within(&self, _max_age_ms: u64) -> bool {
            true
        }
        fn refresh(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<(), crate::error::DaemonError>> + Send + '_>>
        {
            Box::pin(async { Ok(()) })
        }
    }

    fn kernel(
        id: &str,
        relay_alias: Option<&str>,
        machine_alias: &str,
        ready: bool,
    ) -> RelayKernelPresence {
        RelayKernelPresence {
            kernel_id: id.into(),
            machine_id: format!("machine-{machine_alias}"),
            machine_alias: Some(machine_alias.into()),
            relay_alias: relay_alias.map(Into::into),
            kernel_alias: None,
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            capabilities: if ready {
                vec![GATEWAY_CAPABILITY.into()]
            } else {
                Vec::new()
            },
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: format!("key-{id}"),
            local_protocol: None,
            kernel_started_at_ms: None,
        }
    }

    fn directory(kernels: Vec<RelayKernelPresence>) -> (Directory, Arc<Fixed>) {
        let source = Arc::new(Fixed(Mutex::new(kernels)));
        (Directory::new(source.clone()), source)
    }

    /// A list that is old answers at once and is renewed behind the request.
    struct Stale {
        listed: Vec<RelayKernelPresence>,
        refreshes: std::sync::atomic::AtomicU32,
    }

    impl InventorySource for Stale {
        fn via(&self) -> GatewayKernelVia {
            GatewayKernelVia::Hosted
        }
        fn kernels(&self) -> Vec<RelayKernelPresence> {
            self.listed.clone()
        }
        fn is_fresh(&self) -> bool {
            false
        }
        fn refreshed_within(&self, _max_age_ms: u64) -> bool {
            false
        }
        fn refresh(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<(), crate::error::DaemonError>> + Send + '_>>
        {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            // The Cloud answers slowly: a request that waited for this would stall.
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(())
            })
        }
    }

    /// A list that is good enough to route by (fresh) but taken seconds ago.
    struct Aging {
        refreshes: std::sync::atomic::AtomicU32,
    }

    impl InventorySource for Aging {
        fn via(&self) -> GatewayKernelVia {
            GatewayKernelVia::Hosted
        }
        fn kernels(&self) -> Vec<RelayKernelPresence> {
            Vec::new()
        }
        fn is_fresh(&self) -> bool {
            true
        }
        fn refreshed_within(&self, _max_age_ms: u64) -> bool {
            false
        }
        fn refresh(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<(), crate::error::DaemonError>> + Send + '_>>
        {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn the_kernel_listing_renews_a_list_that_is_only_good_enough_to_route_by() {
        let source = Arc::new(Aging {
            refreshes: std::sync::atomic::AtomicU32::new(0),
        });
        let directory = Directory::new(source.clone());
        directory.kernels().await.unwrap();
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_request_is_not_held_for_the_machine_list() {
        let source = Arc::new(Stale {
            listed: vec![kernel("k-b3", Some("b3"), "ovh-b3", true)],
            refreshes: std::sync::atomic::AtomicU32::new(0),
        });
        let directory = Directory::new(source.clone());
        let found = tokio::time::timeout(Duration::from_secs(2), directory.resolve("b3"))
            .await
            .expect("an old list answers without waiting for the refresh")
            .unwrap();
        assert_eq!(found.kernel_id, "k-b3");
        // Only one refresh runs behind the requests, however many arrive.
        for _ in 0..3 {
            directory.resolve("b3").await.unwrap();
        }
        tokio::task::yield_now().await;
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 1);
        // A name the list does not show still asks for a fresh list before saying no.
        let unknown =
            tokio::time::timeout(Duration::from_millis(300), directory.resolve("nope")).await;
        assert!(unknown.is_err(), "an unknown name waits for the fresh list");
    }

    /// The relay cannot renew the list: every renewal opens a new socket to it, and a link
    /// busy with a bulk transfer lets each one time out.
    struct Unrenewable {
        listed: Vec<RelayKernelPresence>,
    }

    impl InventorySource for Unrenewable {
        fn via(&self) -> GatewayKernelVia {
            GatewayKernelVia::Hosted
        }
        fn kernels(&self) -> Vec<RelayKernelPresence> {
            self.listed.clone()
        }
        fn is_fresh(&self) -> bool {
            false
        }
        fn refreshed_within(&self, _max_age_ms: u64) -> bool {
            false
        }
        fn refresh(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<(), crate::error::DaemonError>> + Send + '_>>
        {
            Box::pin(std::future::pending())
        }
    }

    // MP-08 / MP-09 / MP-10 / MP-11 (relayflood, 2026-11-09 06:13-06:19Z): a bulk download
    // kept every list renewal from reaching the relay; five minutes later every call to a
    // kernel the last list showed failed with "the kernel list did not refresh in time".
    #[tokio::test(start_paused = true)]
    async fn a_list_the_relay_cannot_renew_still_routes_to_a_kernel_it_showed() {
        let source = Arc::new(Unrenewable {
            listed: vec![kernel("k-b3", Some("b3"), "ovh-b3", true)],
        });
        let directory = Directory::new(source.clone());
        assert_eq!(directory.resolve("b3").await.unwrap().kernel_id, "k-b3");
        // The incident: no renewal reached the relay for more than five minutes.
        tokio::time::advance(Duration::from_secs(6 * 60)).await;
        let found = tokio::time::timeout(Duration::from_secs(2), directory.resolve("b3"))
            .await
            .expect("a kernel the last list showed is routed to while the list cannot be renewed")
            .expect("a kernel the last list showed stays routable");
        assert_eq!(found.kernel_id, "k-b3");
    }

    /// An old list the Cloud directory refuses to renew.
    struct Failing {
        limited: bool,
        listed: Mutex<Vec<RelayKernelPresence>>,
        refreshes: std::sync::atomic::AtomicU32,
    }

    impl InventorySource for Failing {
        fn via(&self) -> GatewayKernelVia {
            GatewayKernelVia::Hosted
        }
        fn kernels(&self) -> Vec<RelayKernelPresence> {
            self.listed.lock().unwrap().clone()
        }
        fn is_fresh(&self) -> bool {
            false
        }
        fn refreshed_within(&self, _max_age_ms: u64) -> bool {
            false
        }
        fn refresh(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<(), crate::error::DaemonError>> + Send + '_>>
        {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                if self.limited {
                    return Err(crate::error::DaemonError::CloudDiscoveryLimited { seconds: 37 });
                }
                Err(crate::error::DaemonError::RelayTransport {
                    operation: "list relay kernels",
                    code: "cloud_request_failed".into(),
                    retryable: true,
                    message: "cloud relay request failed with 503".into(),
                })
            })
        }
    }

    #[tokio::test]
    async fn row2596_limited_refresh_cannot_renew_a_stale_live_sighting() {
        let (mut directory, _) = directory(vec![kernel("k-b3", Some("b3"), "ovh-b3", true)]);
        let live = directory.kernels().await.unwrap();
        assert_eq!(live[0].status, GatewayKernelStatus::Online);
        directory.source = Arc::new(Failing {
            limited: true,
            listed: Mutex::new(vec![kernel("k-b3", Some("b3"), "ovh-b3", true)]),
            refreshes: std::sync::atomic::AtomicU32::new(0),
        });
        let previous = crate::session::unix_epoch_ms() - 15_000;
        directory
            .seen
            .lock()
            .unwrap()
            .get_mut("k-b3")
            .unwrap()
            .last_seen_ms = previous;
        let retained = directory.kernels().await.unwrap();
        assert_eq!(retained[0].last_seen_ms, previous);
        assert_eq!(retained[0].status, GatewayKernelStatus::Offline);
        assert_eq!(directory.resolve("b3").await.unwrap().kernel_id, "k-b3");
        let expired = crate::session::unix_epoch_ms()
            - crate::runtime::machine_presence::RECONNECTING_WINDOW_MS
            - 1;
        directory
            .seen
            .lock()
            .unwrap()
            .get_mut("k-b3")
            .unwrap()
            .last_seen_ms = expired;
        directory.resolve("b3").await.unwrap();
        assert!(matches!(
            directory.kernels().await,
            Err(GatewayError::DirectoryLimited { .. })
        ));
    }

    #[tokio::test]
    async fn row2596_keeps_reconnecting_kernels_on_429() {
        let (mut directory, source) = directory(vec![kernel("k-b3", Some("b3"), "ovh-b3", true)]);
        assert_eq!(
            directory.kernels().await.unwrap()[0].status,
            GatewayKernelStatus::Online
        );
        source.0.lock().unwrap().clear();
        let retained = directory.kernels().await.unwrap();
        assert_eq!(retained[0].status, GatewayKernelStatus::Offline);
        directory.source = Arc::new(Failing {
            limited: true,
            listed: Mutex::new(Vec::new()),
            refreshes: std::sync::atomic::AtomicU32::new(0),
        });
        assert_eq!(directory.kernels().await.unwrap(), retained);
        let gone_ms = crate::runtime::machine_presence::RECONNECTING_WINDOW_MS + 1;
        directory
            .seen
            .lock()
            .unwrap()
            .get_mut("k-b3")
            .unwrap()
            .last_seen_ms = crate::session::unix_epoch_ms() - gone_ms;
        assert!(matches!(
            directory.kernels().await,
            Err(GatewayError::DirectoryLimited { .. })
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn row2596_refresh_log_counts_starters_at_most_once_a_minute() {
        let logs = crate::logging::capture::start();
        let directory = Directory::new(Arc::new(Failing {
            limited: false,
            listed: Mutex::new(vec![kernel("k-b3", Some("b3"), "ovh-b3", true)]),
            refreshes: std::sync::atomic::AtomicU32::new(0),
        }));
        for _ in 0..3 {
            directory.kernels().await.unwrap_err();
        }
        directory.resolve("b3").await.unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(60)).await;
        directory.kernels().await.unwrap_err();
        let lines: Vec<_> = logs
            .records()
            .into_iter()
            .filter(|line| line.contains("Gateway kernel list refresh"))
            .collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains(r#""list":1"#));
        assert!(lines[1].contains(r#""list":3"#));
        assert!(lines[1].contains(r#""forward":1"#));
        assert!(lines[1].contains(r#""count":4"#));
    }

    #[tokio::test(start_paused = true)]
    async fn row2596_limit_names_the_wait_and_keeps_the_last_kernel_list() {
        let source = Arc::new(Failing {
            limited: true,
            listed: Mutex::new(Vec::new()),
            refreshes: std::sync::atomic::AtomicU32::new(0),
        });
        let directory = Directory::new(source.clone());
        let message = directory.kernels().await.unwrap_err().message();
        assert!(
            message.contains("429") && message.contains("retry in 37 seconds"),
            "{message}"
        );
        source
            .listed
            .lock()
            .unwrap()
            .push(kernel("k-b3", Some("b3"), "ovh-b3", true));
        assert_eq!(directory.kernels().await.unwrap()[0].kernel_id, "k-b3");
        for _ in 0..180 {
            assert_eq!(directory.resolve("b3").await.unwrap().kernel_id, "k-b3");
            tokio::time::advance(Duration::from_millis(200)).await;
        }
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 1);
        tokio::time::advance(Duration::from_secs(1)).await;
        directory.kernels().await.unwrap();
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 2);
    }

    // Row 785: the last list dropped a kernel the relay still carries, and the list cannot be
    // renewed. The relay alone says whether that kernel is connected, so it is still asked.
    #[tokio::test]
    async fn a_known_kernel_the_last_list_dropped_is_routed_while_the_list_cannot_be_renewed() {
        let source = Arc::new(Failing {
            limited: false,
            listed: Mutex::new(vec![kernel("k-b3", Some("b3"), "ovh-b3", true)]),
            refreshes: std::sync::atomic::AtomicU32::new(0),
        });
        let directory = Directory::new(source.clone());
        assert_eq!(directory.resolve("b3").await.unwrap().kernel_id, "k-b3");
        source.listed.lock().unwrap().clear();
        let found = directory
            .resolve("b3")
            .await
            .expect("a known kernel is routed to though the list cannot be renewed");
        assert_eq!(found.kernel_id, "k-b3");
        // The list is still renewed behind the request.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(source.refreshes.load(Ordering::SeqCst) >= 1);
        // A name no list showed still needs the list, and says the list is unavailable.
        assert_eq!(
            directory.resolve("nope").await.unwrap_err().code(),
            "kernel_unreachable"
        );
    }

    /// A list whose renewal shows the relay's names as they are now.
    struct Renamed {
        fresh: bool,
        listed: Mutex<Vec<RelayKernelPresence>>,
        renewed: Mutex<Vec<RelayKernelPresence>>,
        refreshes: std::sync::atomic::AtomicU32,
    }

    impl InventorySource for Renamed {
        fn via(&self) -> GatewayKernelVia {
            GatewayKernelVia::Hosted
        }
        fn kernels(&self) -> Vec<RelayKernelPresence> {
            self.listed.lock().unwrap().clone()
        }
        fn is_fresh(&self) -> bool {
            self.fresh
        }
        fn refreshed_within(&self, _max_age_ms: u64) -> bool {
            self.fresh
        }
        fn refresh(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<(), crate::error::DaemonError>> + Send + '_>>
        {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            *self.listed.lock().unwrap() = self.renewed.lock().unwrap().clone();
            Box::pin(async { Ok(()) })
        }
    }

    // The first kernel of a machine disconnects and the relay gives its name `b3` to the next
    // one (`b3-2` before). A list, old or taken a moment ago, still shows that one as `b3-2`:
    // `b3` is not sent to the kernel that left, the renewed list shows both kernels carry it.
    #[tokio::test]
    async fn a_name_the_relay_gave_to_another_kernel_is_asked_of_a_renewed_list() {
        for fresh in [false, true] {
            let (first, second) = (
                kernel("k-first", Some("b3"), "ovh-b3", true),
                kernel("k-second", Some("b3-2"), "ovh-b3", true),
            );
            let source = Arc::new(Renamed {
                fresh,
                listed: Mutex::new(vec![first.clone(), second.clone()]),
                renewed: Mutex::new(vec![first, second.clone()]),
                refreshes: std::sync::atomic::AtomicU32::new(0),
            });
            let directory = Directory::new(source.clone());
            assert_eq!(directory.resolve("b3").await.unwrap().kernel_id, "k-first");
            // Let a renewal behind that request finish before the list changes.
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            *source.listed.lock().unwrap() = vec![second.clone()];
            *source.renewed.lock().unwrap() = vec![kernel("k-second", Some("b3"), "ovh-b3", true)];
            let before = source.refreshes.load(Ordering::SeqCst);
            let ambiguous = directory.resolve("b3").await.unwrap_err();
            assert_eq!(ambiguous.code(), "kernel_ambiguous", "fresh list: {fresh}");
            let message = ambiguous.message();
            assert!(
                message.contains("k-first") && message.contains("k-second"),
                "{message}"
            );
            assert!(source.refreshes.load(Ordering::SeqCst) > before);
            // The kernel that left is still asked by its id, at once.
            assert_eq!(
                directory.resolve("k-first").await.unwrap().kernel_id,
                "k-first"
            );
        }
    }

    /// A renewal that waits until the test lets it finish.
    struct HeldRenewal {
        listed: Mutex<Vec<RelayKernelPresence>>,
        renewed: Mutex<Vec<RelayKernelPresence>>,
        refreshes: std::sync::atomic::AtomicU32,
        release: tokio::sync::Semaphore,
    }

    impl InventorySource for HeldRenewal {
        fn via(&self) -> GatewayKernelVia {
            GatewayKernelVia::Hosted
        }
        fn kernels(&self) -> Vec<RelayKernelPresence> {
            self.listed.lock().unwrap().clone()
        }
        fn is_fresh(&self) -> bool {
            true
        }
        fn refreshed_within(&self, _max_age_ms: u64) -> bool {
            false
        }
        fn refresh(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<(), crate::error::DaemonError>> + Send + '_>>
        {
            self.refreshes.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                let _released = self.release.acquire().await.unwrap();
                *self.listed.lock().unwrap() = self.renewed.lock().unwrap().clone();
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn row2596_simultaneous_lists_join_the_same_refresh() {
        let source = Arc::new(HeldRenewal {
            listed: Mutex::new(Vec::new()),
            renewed: Mutex::new(vec![kernel("k-b3", Some("b3"), "ovh-b3", true)]),
            refreshes: std::sync::atomic::AtomicU32::new(0),
            release: tokio::sync::Semaphore::new(0),
        });
        let directory = Directory::new(source.clone());
        let release = async {
            tokio::task::yield_now().await;
            source.release.add_permits(2);
        };
        let (one, two, ()) = tokio::join!(directory.kernels(), directory.kernels(), release);
        assert_eq!(one.unwrap()[0].kernel_id, "k-b3");
        assert_eq!(two.unwrap()[0].kernel_id, "k-b3");
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 1);
    }

    // Review P2 on #1853: a burst of requests for a name only a departed kernel carried shares
    // one renewal instead of each asking the relay for the whole list.
    #[tokio::test]
    async fn requests_for_a_departed_kernels_name_share_one_renewal() {
        let (first, second) = (
            kernel("k-first", Some("b3"), "ovh-b3", true),
            kernel("k-second", Some("b3-2"), "ovh-b3", true),
        );
        let source = Arc::new(HeldRenewal {
            listed: Mutex::new(vec![first.clone(), second.clone()]),
            renewed: Mutex::new(vec![kernel("k-second", Some("b3"), "ovh-b3", true)]),
            refreshes: std::sync::atomic::AtomicU32::new(0),
            release: tokio::sync::Semaphore::new(0),
        });
        let directory = Directory::new(source.clone());
        assert_eq!(directory.resolve("b3").await.unwrap().kernel_id, "k-first");
        *source.listed.lock().unwrap() = vec![second];
        let release = async {
            for _ in 0..20 {
                tokio::task::yield_now().await;
            }
            source.release.add_permits(8);
        };
        let (one, two, ()) =
            tokio::join!(directory.resolve("b3"), directory.resolve("b3"), release);
        assert_eq!(
            source.refreshes.load(Ordering::SeqCst),
            1,
            "one renewal for both"
        );
        for answer in [one, two] {
            assert_eq!(answer.unwrap_err().code(), "kernel_ambiguous");
        }
    }

    // Review P2 on #1853: the gateway cancels lookups in normal use. A request waiting on a
    // renewal that a cancelled request started uses that renewal instead of starting another.
    #[tokio::test]
    async fn a_renewal_outlives_the_cancelled_request_that_started_it() {
        let (first, second) = (
            kernel("k-first", Some("b3"), "ovh-b3", true),
            kernel("k-second", Some("b3-2"), "ovh-b3", true),
        );
        let source = Arc::new(HeldRenewal {
            listed: Mutex::new(vec![first.clone(), second.clone()]),
            renewed: Mutex::new(vec![kernel("k-second", Some("b3"), "ovh-b3", true)]),
            refreshes: std::sync::atomic::AtomicU32::new(0),
            release: tokio::sync::Semaphore::new(0),
        });
        let directory = Directory::new(source.clone());
        assert_eq!(directory.resolve("b3").await.unwrap().kernel_id, "k-first");
        *source.listed.lock().unwrap() = vec![second];
        let mut initiating = Box::pin(directory.resolve("b3"));
        let mut waiting = Box::pin(directory.resolve("b3"));
        for _ in 0..20 {
            assert!(futures_util::poll!(initiating.as_mut()).is_pending());
            assert!(futures_util::poll!(waiting.as_mut()).is_pending());
            tokio::task::yield_now().await;
        }
        assert_eq!(source.refreshes.load(Ordering::SeqCst), 1);
        drop(initiating);
        source.release.add_permits(8);
        let answer = waiting.await;
        assert_eq!(
            source.refreshes.load(Ordering::SeqCst),
            1,
            "the waiting request uses the renewal the cancelled one started"
        );
        assert_eq!(answer.unwrap_err().code(), "kernel_ambiguous");
    }

    #[test]
    fn a_machine_without_room_terminals_is_incompatible_before_anything_is_sent() {
        use crate::local::{LocalDaemonRequest, RoomTerminalOperation, RoomTerminalRequest};
        let terminal = LocalDaemonRequest::RoomTerminal(RoomTerminalRequest {
            session_id: "s".into(),
            acting_agent: None,
            host_agent: None,
            operation: RoomTerminalOperation::List,
        });
        let older = kernel("k-old", None, "old", true);
        assert!(incompatibility(&older, &terminal)
            .unwrap()
            .contains("Room terminals"));
        let mut current = older.clone();
        current.capabilities.push(ROOM_TERMINAL_CAPABILITY.into());
        assert_eq!(incompatibility(&current, &terminal), None);
        let list = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
        assert_eq!(incompatibility(&older, &list), None);
    }

    #[test]
    fn a_kernel_older_than_command_status_is_incompatible_before_the_lookup_is_sent() {
        use crate::local::{GetGatewayCommandStatusRequest, LocalDaemonRequest};
        let lookup = LocalDaemonRequest::GetGatewayCommandStatus(GetGatewayCommandStatusRequest {
            command_id: "c-1".into(),
        });
        let mut target = kernel("k-t", None, "t", true);
        target.local_protocol = Some(GATEWAY_COMMAND_STATUS_PROTOCOL - 1);
        assert!(incompatibility(&target, &lookup)
            .unwrap()
            .contains("command status"));
        target.local_protocol = Some(GATEWAY_COMMAND_STATUS_PROTOCOL);
        assert_eq!(incompatibility(&target, &lookup), None);
        target.local_protocol = None;
        assert!(incompatibility(&target, &lookup).is_some());
    }

    // A kernel without durable receipts is never sent a state-changing request: a retry after
    // its crash could run it twice.
    #[test]
    fn a_kernel_without_durable_receipts_only_gets_requests_that_may_run_again() {
        use crate::local::LocalDaemonRequest;
        let legacy = kernel("k-legacy", None, "old", false);
        let create = LocalDaemonRequest::CreateSession(crate::session::CreateSessionRequest::new(
            "workspace",
            "worktree",
        ));
        assert!(incompatibility(&legacy, &create)
            .unwrap()
            .contains("durable receipts"));
        let list = LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest);
        assert_eq!(incompatibility(&legacy, &list), None);
        assert_eq!(
            incompatibility(&kernel("k-new", None, "new", true), &create),
            None
        );
    }

    fn with_protocol(
        mut kernel: RelayKernelPresence,
        protocol: Option<u32>,
    ) -> RelayKernelPresence {
        kernel.local_protocol = protocol;
        kernel
    }

    // Row 490: `chariox kernels` and the agent's kernel list say which protocol each kernel runs
    // and whether it needs an update, from the kernel's own registration; no client decides.
    #[tokio::test]
    async fn the_list_carries_each_kernels_protocol_and_whether_it_needs_an_update() {
        let current = super::super::update_needed::MINIMUM_TARGET_PROTOCOL;
        let (directory, _) = directory(vec![
            with_protocol(kernel("k-new", Some("new"), "m-new", true), Some(current)),
            with_protocol(
                kernel("k-old", Some("old"), "m-old", true),
                Some(current - 1),
            ),
            with_protocol(kernel("k-none", Some("none"), "m-none", false), None),
        ]);
        let listed = directory.kernels().await.unwrap();
        let of = |name: &str| listed.iter().find(|kernel| kernel.name == name).unwrap();
        assert_eq!(of("new").protocol, Some(current));
        assert_eq!(of("new").update, GatewayKernelUpdate::Current);
        assert_eq!(of("old").protocol, Some(current - 1));
        assert_eq!(of("old").update, GatewayKernelUpdate::UpdateNeeded);
        assert_eq!(of("none").protocol, None);
        assert_eq!(of("none").update, GatewayKernelUpdate::UpdateNeeded);
        // The CLI prints this JSON as it is: null and a state, no error text.
        let printed = serde_json::to_value(of("none")).unwrap();
        assert_eq!(printed["protocol"], serde_json::Value::Null);
        assert_eq!(printed["update"], "update_needed");
        assert_eq!(
            serde_json::to_value(of("new")).unwrap()["protocol"],
            current
        );
    }

    #[tokio::test]
    async fn an_update_changes_the_next_list_and_an_offline_kernel_keeps_its_last_values() {
        let current = super::super::update_needed::MINIMUM_TARGET_PROTOCOL;
        let (directory, source) = directory(vec![with_protocol(
            kernel("k-b3", Some("b3"), "ovh-b3", true),
            Some(current - 1),
        )]);
        let before = directory.kernels().await.unwrap();
        assert_eq!(before[0].update, GatewayKernelUpdate::UpdateNeeded);
        // Hot reload on the new build: the kernel registers again with the new protocol.
        source.0.lock().unwrap()[0].local_protocol = Some(current);
        let after = directory.kernels().await.unwrap();
        assert_eq!(after[0].protocol, Some(current));
        assert_eq!(after[0].update, GatewayKernelUpdate::Current);
        // It stops: listed offline for the reconnecting window with what it last reported.
        source.0.lock().unwrap().clear();
        let gone = directory.kernels().await.unwrap();
        assert_eq!(gone[0].status, GatewayKernelStatus::Offline);
        assert_eq!(gone[0].protocol, Some(current));
        assert_eq!(gone[0].update, GatewayKernelUpdate::Current);
    }

    /// A relay that refused one kernel for its age: the machine list names it, the live list
    /// does not.
    struct Refusing {
        live: Mutex<Vec<RelayKernelPresence>>,
        refused: Mutex<Vec<UpdateNeededKernel>>,
    }

    impl InventorySource for Refusing {
        fn via(&self) -> GatewayKernelVia {
            GatewayKernelVia::Hosted
        }
        fn kernels(&self) -> Vec<RelayKernelPresence> {
            self.live.lock().unwrap().clone()
        }
        fn update_needed_kernels(&self) -> Vec<UpdateNeededKernel> {
            self.refused.lock().unwrap().clone()
        }
        fn is_fresh(&self) -> bool {
            true
        }
        fn refreshed_within(&self, _max_age_ms: u64) -> bool {
            true
        }
        fn refresh(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<(), crate::error::DaemonError>> + Send + '_>>
        {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn a_kernel_the_relay_refused_for_its_age_is_listed_offline_and_needing_an_update() {
        let source = Arc::new(Refusing {
            live: Mutex::new(vec![with_protocol(
                kernel("k-b3", Some("b3"), "ovh-b3", true),
                Some(super::super::update_needed::MINIMUM_TARGET_PROTOCOL),
            )]),
            refused: Mutex::new(vec![
                UpdateNeededKernel {
                    kernel_id: "k-ancient".into(),
                    machine_id: "machine-pc".into(),
                    machine_alias: Some("pc".into()),
                    protocol: Some(1011),
                },
                UpdateNeededKernel {
                    kernel_id: "k-silent".into(),
                    machine_id: "machine-nas".into(),
                    machine_alias: None,
                    protocol: None,
                },
            ]),
        });
        let directory = Directory::new(source.clone());
        let listed = directory.kernels().await.unwrap();
        let ancient = listed
            .iter()
            .find(|kernel| kernel.kernel_id == "k-ancient")
            .unwrap();
        assert_eq!(ancient.name, "pc");
        assert_eq!(ancient.status, GatewayKernelStatus::Offline);
        assert_eq!(ancient.protocol, Some(1011));
        assert_eq!(ancient.update, GatewayKernelUpdate::UpdateNeeded);
        assert!(!ancient.gateway_ready);
        let silent = listed
            .iter()
            .find(|kernel| kernel.kernel_id == "k-silent")
            .unwrap();
        assert_eq!(
            (silent.protocol, silent.update),
            (None, GatewayKernelUpdate::UpdateNeeded)
        );
        assert_eq!(listed.len(), 3);
        // A listed refused kernel is never a route; asking for it says why, not "unknown".
        let refusal = directory.resolve("pc").await.unwrap_err();
        assert_eq!(refusal.code(), "kernel_update_needed");
        assert!(refusal.message().contains("1011"), "{}", refusal.message());
        assert_eq!(
            directory.resolve("k-silent").await.unwrap_err().code(),
            "kernel_offline"
        );
        // It is updated and registers: the refused entry is gone, the live one shows it current.
        source.refused.lock().unwrap().clear();
        source.live.lock().unwrap().push(with_protocol(
            kernel("k-ancient", Some("pc"), "pc", true),
            Some(super::super::update_needed::MINIMUM_TARGET_PROTOCOL),
        ));
        let listed = directory.kernels().await.unwrap();
        let pc: Vec<_> = listed
            .iter()
            .filter(|kernel| kernel.kernel_id == "k-ancient")
            .collect();
        assert_eq!(pc.len(), 1, "{listed:?}");
        assert_eq!(pc[0].status, GatewayKernelStatus::Online);
        assert_eq!(pc[0].update, GatewayKernelUpdate::Current);
    }

    #[tokio::test]
    async fn a_refused_kernel_forgotten_by_the_relay_expires_from_lookup_with_the_list() {
        let source = Arc::new(Refusing {
            live: Mutex::new(vec![]),
            refused: Mutex::new(vec![UpdateNeededKernel {
                kernel_id: "forgotten-refused".into(),
                machine_id: "machine-pc".into(),
                machine_alias: Some("pc".into()),
                protocol: Some(1011),
            }]),
        });
        let directory = Directory::new(source.clone());
        assert_eq!(directory.kernels().await.unwrap().len(), 1);
        source.refused.lock().unwrap().clear();
        assert_eq!(
            directory.resolve("pc").await.unwrap_err().code(),
            "kernel_update_needed"
        );
        directory
            .refused
            .lock()
            .unwrap()
            .get_mut("forgotten-refused")
            .unwrap()
            .last_seen_ms = crate::session::unix_epoch_ms()
            - crate::runtime::machine_presence::RECONNECTING_WINDOW_MS
            - 1;
        assert!(directory.kernels().await.unwrap().is_empty());
        assert_eq!(
            directory.resolve("pc").await.unwrap_err().code(),
            "kernel_unknown"
        );
    }

    #[tokio::test]
    async fn a_name_shared_by_refused_kernels_reports_its_candidates() {
        let source = Arc::new(Refusing {
            live: Mutex::new(vec![]),
            refused: Mutex::new(
                ["refused-one", "refused-two"]
                    .into_iter()
                    .map(|id| UpdateNeededKernel {
                        kernel_id: id.into(),
                        machine_id: "machine-pc".into(),
                        machine_alias: Some("pc".into()),
                        protocol: Some(1011),
                    })
                    .collect(),
            ),
        });
        let directory = Directory::new(source);
        assert_eq!(directory.kernels().await.unwrap().len(), 2);
        let error = directory.resolve("pc").await.unwrap_err();
        assert_eq!(error.code(), "kernel_ambiguous");
        assert!(error.message().contains("refused-one") && error.message().contains("refused-two"));
        assert_eq!(
            directory.resolve("refused-one").await.unwrap_err().code(),
            "kernel_update_needed"
        );
    }

    #[tokio::test]
    async fn a_name_means_one_live_kernel_and_every_other_case_is_a_typed_error() {
        // Registrations name each kernel of a computer apart (`shared-host`, `shared-host-2`);
        // a kernel that registered without a relay name is known by its computer's name.
        let (directory, source) = directory(vec![
            kernel("k-b3", Some("b3"), "ovh-b3", true),
            kernel("k-old", Some("shared-host-2"), "shared-host", false),
            kernel("k-x", Some("shared-host"), "shared-host", true),
            kernel("k-y", None, "twin", true),
            kernel("k-z", None, "twin", true),
        ]);
        assert_eq!(directory.resolve("b3").await.unwrap().kernel_id, "k-b3");
        assert_eq!(directory.resolve("ovh-b3").await.unwrap().kernel_id, "k-b3");
        assert_eq!(directory.resolve("k-b3").await.unwrap().kernel_id, "k-b3");
        assert_eq!(
            directory.resolve("shared-host").await.unwrap().kernel_id,
            "k-x"
        );
        assert_eq!(
            directory.resolve("shared-host-2").await.unwrap().kernel_id,
            "k-old"
        );
        assert_eq!(
            directory.resolve("nope").await.unwrap_err().code(),
            "kernel_unknown"
        );
        let ambiguous = directory.resolve("twin").await.unwrap_err();
        assert_eq!(ambiguous.code(), "kernel_ambiguous");
        let message = ambiguous.message();
        assert!(
            message.contains("k-y") && message.contains("k-z"),
            "{message}"
        );
        assert_eq!(directory.resolve("k-z").await.unwrap().kernel_id, "k-z");
        // The kernel disappears from the live list: it stays known, offline, with its last-seen time.
        // A request still goes to it through the relay, which alone says whether it is connected.
        source.0.lock().unwrap().remove(0);
        assert_eq!(directory.resolve("b3").await.unwrap().kernel_id, "k-b3");
        let listed = directory.kernels().await.unwrap();
        let b3 = listed.iter().find(|m| m.name == "b3").unwrap();
        assert_eq!(b3.status, GatewayKernelStatus::Offline);
        assert!(b3.last_seen_ms > 0 && b3.gateway_ready);
        assert_eq!(b3.label, "b3");
        let old = listed.iter().find(|m| m.name == "shared-host-2").unwrap();
        assert!(!old.gateway_ready && old.status == GatewayKernelStatus::Online);
        assert!(
            listed
                .iter()
                .any(|m| m.name == "twin" && m.kernel_id == "k-y"),
            "a kernel without a relay name is shown by its computer's name"
        );
        // Gone for longer than the reconnecting window it is offline, and no list shows it.
        let gone_ms = crate::runtime::machine_presence::RECONNECTING_WINDOW_MS + 1;
        directory
            .seen
            .lock()
            .unwrap()
            .get_mut("k-b3")
            .unwrap()
            .last_seen_ms = crate::session::unix_epoch_ms() - gone_ms;
        let listed = directory.kernels().await.unwrap();
        assert!(listed.iter().all(|m| m.name != "b3"), "{listed:?}");
        assert!(listed.iter().any(|m| m.name == "shared-host"));
    }

    struct LinkedDirectorySource {
        live: Mutex<Vec<RelayKernelPresence>>,
        refused: Mutex<Vec<UpdateNeededKernel>>,
        linked: Mutex<Option<std::collections::BTreeSet<String>>>,
    }

    impl InventorySource for LinkedDirectorySource {
        fn via(&self) -> GatewayKernelVia {
            GatewayKernelVia::Hosted
        }
        fn kernels(&self) -> Vec<RelayKernelPresence> {
            self.live.lock().unwrap().clone()
        }
        fn update_needed_kernels(&self) -> Vec<UpdateNeededKernel> {
            self.refused.lock().unwrap().clone()
        }
        fn linked_kernels(&self) -> Option<std::collections::BTreeSet<String>> {
            self.linked.lock().unwrap().clone()
        }
        fn is_fresh(&self) -> bool {
            true
        }
        fn refreshed_within(&self, _max_age_ms: u64) -> bool {
            true
        }
        fn refresh(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<(), crate::error::DaemonError>> + Send + '_>>
        {
            Box::pin(async { Ok(()) })
        }
    }

    fn id_set(ids: &[&str]) -> std::collections::BTreeSet<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    // Row 436: a kernel removed/unlinked in Cloud disappears on the next fresh directory refresh
    // instead of lingering "offline" for the 10-minute reconnecting window, while a transiently
    // offline kernel that Cloud still links remains listed offline.
    #[tokio::test]
    async fn an_unlinked_kernel_is_pruned_immediately_on_a_fresh_directory_read() {
        let source = Arc::new(LinkedDirectorySource {
            live: Mutex::new(vec![
                kernel("k-kept", Some("kept"), "m-kept", true),
                kernel("k-reboot", Some("reboot"), "m-reboot", true),
                kernel("k-removed", Some("removed"), "m-removed", true),
            ]),
            refused: Mutex::new(vec![
                UpdateNeededKernel {
                    kernel_id: "k-refused-kept".into(),
                    machine_id: "m-refused-kept".into(),
                    machine_alias: Some("refused-kept".into()),
                    protocol: Some(1011),
                },
                UpdateNeededKernel {
                    kernel_id: "k-refused-removed".into(),
                    machine_id: "m-refused-removed".into(),
                    machine_alias: Some("refused-removed".into()),
                    protocol: Some(1011),
                },
            ]),
            linked: Mutex::new(Some(id_set(&[
                "k-kept",
                "k-reboot",
                "k-removed",
                "k-refused-kept",
                "k-refused-removed",
            ]))),
        });
        let directory = Directory::new(source.clone());
        assert_eq!(directory.kernels().await.unwrap().len(), 5);

        // Fresh Cloud read: k-removed and k-refused-removed are unlinked; k-reboot and
        // k-refused-kept are offline but still linked.
        *source.live.lock().unwrap() = vec![kernel("k-kept", Some("kept"), "m-kept", true)];
        source.refused.lock().unwrap().clear();
        *source.linked.lock().unwrap() = Some(id_set(&["k-kept", "k-reboot", "k-refused-kept"]));

        let listed = directory.kernels().await.unwrap();
        assert!(
            listed.iter().all(|k| k.kernel_id != "k-removed"),
            "removed kernel must be pruned immediately: {listed:?}"
        );
        assert!(
            listed.iter().all(|k| k.kernel_id != "k-refused-removed"),
            "removed refused kernel must be pruned immediately: {listed:?}"
        );
        let kept = listed.iter().find(|k| k.kernel_id == "k-kept").unwrap();
        assert_eq!(kept.status, GatewayKernelStatus::Online);
        let reboot = listed.iter().find(|k| k.kernel_id == "k-reboot").unwrap();
        assert_eq!(reboot.status, GatewayKernelStatus::Offline);
        let refused_kept = listed
            .iter()
            .find(|k| k.kernel_id == "k-refused-kept")
            .unwrap();
        assert_eq!(refused_kept.status, GatewayKernelStatus::Offline);
        assert_eq!(
            directory.resolve("removed").await.unwrap_err().code(),
            "kernel_unknown"
        );
        assert_eq!(
            directory
                .resolve("refused-removed")
                .await
                .unwrap_err()
                .code(),
            "kernel_unknown"
        );
    }

    // Row 436: when Cloud did not answer freshly (cached fallback or self-hosted relay),
    // `linked_kernels()` is None and previously seen kernels keep the 10-minute grace window.
    #[tokio::test]
    async fn an_unreachable_cloud_directory_keeps_previously_seen_kernels_for_reconnecting_window()
    {
        let source = Arc::new(LinkedDirectorySource {
            live: Mutex::new(vec![kernel("k-b3", Some("b3"), "ovh-b3", true)]),
            refused: Mutex::new(vec![UpdateNeededKernel {
                kernel_id: "k-ancient".into(),
                machine_id: "machine-pc".into(),
                machine_alias: Some("pc".into()),
                protocol: Some(1011),
            }]),
            linked: Mutex::new(Some(id_set(&["k-b3", "k-ancient"]))),
        });
        let directory = Directory::new(source.clone());
        assert_eq!(directory.kernels().await.unwrap().len(), 2);

        source.live.lock().unwrap().clear();
        source.refused.lock().unwrap().clear();
        *source.linked.lock().unwrap() = None;

        let listed = directory.kernels().await.unwrap();
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert_eq!(
            listed
                .iter()
                .find(|k| k.kernel_id == "k-b3")
                .unwrap()
                .status,
            GatewayKernelStatus::Offline
        );
        assert_eq!(
            listed
                .iter()
                .find(|k| k.kernel_id == "k-ancient")
                .unwrap()
                .status,
            GatewayKernelStatus::Offline
        );
    }

    // Row 437: Cloud's canonical display name carried in relay_alias is shown by kernels(),
    // matched by resolve(), and retained while an offline kernel is still reconnecting.
    #[tokio::test]
    async fn directory_keeps_canonical_cloud_name_for_listing_resolution_and_offline_reconnecting_entries(
    ) {
        let aee8 = kernel("k-aee8", Some("ns3042610-7 (AEE8)"), "ns3042610", true);
        let beef = kernel("k-beef", Some("ns3042610-8 (BEEF)"), "ns3042610", true);
        let (directory, source) = directory(vec![aee8, beef.clone()]);

        let listed = directory.kernels().await.unwrap();
        let entry = listed.iter().find(|k| k.kernel_id == "k-aee8").unwrap();
        assert_eq!(entry.name, "ns3042610-7 (AEE8)");
        assert_eq!(entry.label, "ns3042610-7 (AEE8)");
        assert_eq!(entry.status, GatewayKernelStatus::Online);
        assert_eq!(
            directory
                .resolve("ns3042610-7 (AEE8)")
                .await
                .unwrap()
                .kernel_id,
            "k-aee8"
        );

        // k-aee8 disconnects while k-beef stays online with its stable canonical name.
        *source.0.lock().unwrap() = vec![beef];
        let listed = directory.kernels().await.unwrap();
        let offline = listed.iter().find(|k| k.kernel_id == "k-aee8").unwrap();
        assert_eq!(offline.name, "ns3042610-7 (AEE8)");
        assert_eq!(offline.label, "ns3042610-7 (AEE8)");
        assert_eq!(offline.status, GatewayKernelStatus::Offline);
        let online = listed.iter().find(|k| k.kernel_id == "k-beef").unwrap();
        assert_eq!(online.name, "ns3042610-8 (BEEF)");
        assert_eq!(online.status, GatewayKernelStatus::Online);
        assert_eq!(
            directory
                .resolve("ns3042610-8 (BEEF)")
                .await
                .unwrap()
                .kernel_id,
            "k-beef"
        );
    }
}
