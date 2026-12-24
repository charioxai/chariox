//! Remote relay inventory projection refresh and liveness probing.

use std::future::Future;

use futures_util::FutureExt;

use crate::config::DaemonConfig;
use crate::runtime::machine_presence;
use crate::runtime::projection::{
    DaemonConfigProjectionStore, LivePassVerdict, RemoteRelayInventoryProjectionStore,
};
use crate::session::unix_epoch_ms;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

use super::*;
use relay_discovery::authorization::DirectoryMembership;

const REMOTE_INVENTORY_PROJECTION_REFRESH_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
enum RemoteInventoryRefreshResult {
    Refreshed,
    Failed(String),
    TimedOut,
}

/// The periodic refresh is slow on purpose; a failed one (Cloud unreachable
/// after an outage) retries on the next heartbeat so the Room list's
/// machine list recovers within seconds.
pub(super) fn remote_inventory_refresh_due(
    heartbeat_tick: u64,
    task: &mut Option<JoinHandle<bool>>,
) -> bool {
    let last_refreshed = match task.as_mut() {
        Some(running) if !running.is_finished() => return false,
        Some(finished) => matches!(finished.now_or_never(), Some(Ok(true))),
        None => true,
    };
    *task = None;
    !last_refreshed || heartbeat_tick.is_multiple_of(RELAY_ROOM_LIST_INTERVAL_TICKS)
}

/// The machine list is kept warm for the clients that subscribed to it; with none attached, a
/// request for it refreshes it on demand, so an idle kernel does not ask Cloud and the relay for it
/// every 500 s. The first client to subscribe finds the refresh already started.
pub(super) fn inventory_refresh_wanted(
    attached: bool,
    was_attached: bool,
    due: bool,
    no_refresh_running: bool,
) -> bool {
    attached && (due || (!was_attached && no_refresh_running))
}

/// Row 2131: while the list shows a machine as Reconnecting it is read again soon, not only at the
/// regular pass: after a relay restart this kernel can link before the others. Counted in
/// heartbeats since the link or the last such read, each wait twice the one before; a machine
/// that stays away leaves the list after ten minutes.
#[derive(Default)]
pub(super) struct ReconnectingReads {
    heartbeats: u64,
    reads: u32,
}

impl ReconnectingReads {
    pub(super) fn due(&mut self, reconnecting: bool) -> bool {
        if !reconnecting {
            *self = Self::default();
            return false;
        }
        self.heartbeats += 1;
        if self.heartbeats < 1 << self.reads.min(6) {
            return false;
        }
        self.heartbeats = 0;
        self.reads += 1;
        true
    }
}

pub(super) fn abort_inventory_refresh_task(task: &mut Option<JoinHandle<bool>>) {
    if let Some(handle) = task.take() {
        handle.abort();
    }
}

/// The relay is unreachable: the projection falls back to the machines the kernel remembers, which
/// keep aging into Reconnecting and Offline without a relay query.
pub(super) fn retain_remembered_remote_machines(router: &CommandRouter) {
    if let Err(error) = router.retain_remembered_remote_machines() {
        crate::logging::warn_with_fields(
            "daemon.relay_client",
            "remembered machines could not be projected",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
}

pub(crate) fn retain_remembered_machines(
    host_machine_id: &str,
    projection: &RemoteRelayInventoryProjectionStore,
) -> Result<(), DaemonError> {
    // The projection is written while the registry is held, so a Remove that lands between the
    // registry read and the projection write cannot be undone by this pass.
    DaemonConfig::update_machine_registry(|registry| {
        projection.retain_remembered(machine_presence::reconcile(
            registry,
            Vec::new(),
            &projection.online_machine_ids(),
            host_machine_id,
            unix_epoch_ms(),
        ));
    })
}

/// A Remove can land while a live pass awaits the relay; the pass then starts over, this many
/// times at most.
const LIVE_PASS_ATTEMPTS: usize = 3;

pub(super) fn spawn_remote_inventory_projection_refresh(
    router: Arc<CommandRouter>,
) -> JoinHandle<bool> {
    tokio::spawn(async move {
        run_remote_inventory_refresh(router.refresh_remote_relay_inventory_projection()).await
    })
}

async fn run_remote_inventory_refresh<F, E>(refresh: F) -> bool
where
    F: Future<Output = Result<(), E>>,
    E: ToString,
{
    match bounded_remote_inventory_refresh(refresh, REMOTE_INVENTORY_PROJECTION_REFRESH_TIMEOUT)
        .await
    {
        RemoteInventoryRefreshResult::Refreshed => true,
        RemoteInventoryRefreshResult::Failed(error) => {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "remote relay inventory refresh failed",
                serde_json::json!({
                    "error": error,
                }),
            );
            // Cloud refused with "retry in N seconds": the next heartbeat would only be
            // refused again, so this refresh keeps its slot until then.
            if let Some(wait) = cloud_retry_hint(&error) {
                tokio::time::sleep(wait).await;
            }
            false
        }
        RemoteInventoryRefreshResult::TimedOut => {
            crate::logging::warn_with_fields(
                "daemon.relay_client",
                "remote relay inventory refresh timed out",
                serde_json::json!({
                    "timeout_ms": REMOTE_INVENTORY_PROJECTION_REFRESH_TIMEOUT.as_millis(),
                }),
            );
            false
        }
    }
}

async fn bounded_remote_inventory_refresh<F, E>(
    refresh: F,
    refresh_timeout: Duration,
) -> RemoteInventoryRefreshResult
where
    F: Future<Output = Result<(), E>>,
    E: ToString,
{
    match timeout(refresh_timeout, refresh).await {
        Ok(Ok(())) => RemoteInventoryRefreshResult::Refreshed,
        Ok(Err(error)) => RemoteInventoryRefreshResult::Failed(error.to_string()),
        Err(_) => RemoteInventoryRefreshResult::TimedOut,
    }
}

/// Renews the kernel list over the relay connection `relay_state` holds; with none (first
/// start, relay down) it asks over a socket of its own.
pub(crate) async fn refresh_remote_inventory_projection(
    config_projection: DaemonConfigProjectionStore,
    projection: RemoteRelayInventoryProjectionStore,
    relay_state: Option<Arc<RwLock<RelayClientState>>>,
) -> Result<(), DaemonError> {
    let main = relay_state.map(MainConnection::new);
    let mut runtime_config = config_projection.snapshot();
    if runtime_config.relay_url.is_none() || runtime_config.relay_token.is_none() {
        return retain_remembered_machines(&runtime_config.host_machine_id, &projection);
    }
    runtime_config.relay_request_timeout_ms = runtime_config
        .relay_request_timeout_ms
        .min(REMOTE_INVENTORY_RELAY_TIMEOUT_MS);
    let directory = crate::runtime::cloud_relay_control::active_cloud_profile(&runtime_config)
        .map(relay_discovery::authorization::cloud_directory_key);
    for _ in 0..LIVE_PASS_ATTEMPTS {
        let pass = projection.begin_live_pass();
        let seen = live_pass(&runtime_config, &projection, main.as_ref()).await?;
        let verdict = DaemonConfig::update_machine_registry(|registry| {
            // Compare and set, before anything is written: a pass that a newer pass or a Remove
            // overtook changes neither the registry nor the projection.
            let verdict = projection.live_pass_verdict(pass);
            if verdict != LivePassVerdict::Publish {
                return verdict;
            }
            let mut fresh_linked_kernels = None;
            // Membership is the directory's: a machine Cloud no longer links (Remove unlinks it)
            // is forgotten by every kernel that remembers it through that directory, not only
            // the one that was asked. Records of a private relay or a pairing are no directory's.
            if let Some(directory) = &directory {
                machine_presence::record_directory_of_machines(
                    registry,
                    &seen.listed,
                    directory,
                    seen.fresh_membership
                        .as_ref()
                        .and_then(|membership| membership.linked_machines.as_ref()),
                    &runtime_config.host_machine_id,
                );
                if let Some(membership) = seen.fresh_membership {
                    fresh_linked_kernels = Some(membership.linked.clone());
                    projection.record_directory_read(membership.linked);
                    projection.record_directory_machines(directory, membership.linked_machines);
                    let unlinked = projection.gone_machines(
                        directory,
                        registry
                            .iter()
                            .filter(|entry| entry.directory.as_deref() == Some(directory))
                            .map(|entry| &entry.machine_id),
                    );
                    machine_presence::forget_unlinked(registry, directory, &unlinked);
                }
            }
            let mut inventory = machine_presence::reconcile(
                registry,
                seen.listed,
                &projection.online_machine_ids(),
                &runtime_config.host_machine_id,
                unix_epoch_ms(),
            );
            inventory.directory = directory.clone();
            projection.publish_live(pass, inventory, seen.remote_kernels, fresh_linked_kernels)
        })?;
        match verdict {
            // A superseded pass has nothing to add: the newer list is the one shown.
            LivePassVerdict::Publish | LivePassVerdict::Superseded => return Ok(()),
            LivePassVerdict::RegistryChanged => {}
        }
    }
    Err(DaemonError::LocalTransport {
        operation: "refresh remote machines",
        message: format!(
            "the machine registry changed during each of {LIVE_PASS_ATTEMPTS} passes; the next refresh tries again"
        ),
    })
}

/// What one live pass saw, written only if it publishes.
struct LivePassSeen {
    listed: Vec<crate::local::RemoteMachineRecord>,
    remote_kernels: Vec<chariox_relay::protocol::RelayKernelPresence>,
    fresh_membership: Option<DirectoryMembership>,
}

/// What the relay lists now: the machines a client can reach and their live kernels.
async fn live_pass(
    runtime_config: &DaemonConfig,
    projection: &RemoteRelayInventoryProjectionStore,
    main: Option<&MainConnection>,
) -> Result<LivePassSeen, DaemonError> {
    let mut fresh_membership = None;
    let mut linked_kernel_ids = None;
    let mut directory_names = std::collections::BTreeMap::new();
    let visible_kernel_ids = if let Some(profile) =
        crate::runtime::cloud_relay_control::active_cloud_profile(runtime_config)
    {
        relay_discovery::authorization::visible_directory(profile)
            .await?
            .map(|visible| {
                fresh_membership = visible.fresh_membership;
                linked_kernel_ids = Some(visible.linked);
                directory_names = visible.names;
                visible.online
            })
    } else {
        None
    };
    let live_machines = relay_discovery::list_live_machines_over(runtime_config, main).await?;
    let update_needed = update_needed_kernels(&live_machines, linked_kernel_ids.as_ref());
    let mut remote_machines = crate::local::provider_requests::remote_machine_records(
        live_machines,
        &runtime_config.host_machine_id,
    );
    let (_, previous_kernels) = projection.snapshot();
    let known_kernel_ids = previous_kernels
        .into_iter()
        .map(|kernel| kernel.kernel_id)
        .collect::<std::collections::BTreeSet<_>>();
    let mut remote_kernels = Vec::new();
    for machine in remote_machines
        .iter()
        .filter(|machine| machine.kernel_count > 0)
    {
        let kernels = relay_discovery::list_live_kernels_for_machine_over(
            runtime_config,
            main,
            &machine.machine_id,
        )
        .await?;
        let kernels = apply_directory_names(
            kernels
                .into_iter()
                .filter(|k| {
                    visible_kernel_ids
                        .as_ref()
                        .is_none_or(|ids| ids.contains(&k.kernel_id))
                })
                .collect(),
            &directory_names,
        );
        remote_kernels
            .extend(validate_live_relay_kernels(runtime_config, &known_kernel_ids, kernels).await);
    }
    for machine in &mut remote_machines {
        machine.kernels = remote_kernels
            .iter()
            .filter(|kernel| kernel.machine_id == machine.machine_id)
            .map(|kernel| crate::local::RemoteMachineKernel {
                kernel_id: kernel.kernel_id.clone(),
                local_protocol: kernel.local_protocol,
            })
            .chain(
                update_needed
                    .iter()
                    .filter(|(machine_id, _)| *machine_id == machine.machine_id)
                    .map(|(_, kernel)| kernel.clone()),
            )
            .collect();
        machine.kernel_count = machine.kernels.len();
    }
    let listed = listed_remote_machines(
        remote_machines,
        &runtime_config.host_machine_id,
        visible_kernel_ids.is_some(),
    );
    Ok(LivePassSeen {
        listed,
        remote_kernels,
        fresh_membership,
    })
}

/// Replaces the relay's ephemeral live-only numbering with Cloud's canonical target name when the
/// Cloud directory provides one, falling back to the relay's alias otherwise (e.g. private relays).
fn apply_directory_names(
    kernels: Vec<chariox_relay::protocol::RelayKernelPresence>,
    directory_names: &std::collections::BTreeMap<String, String>,
) -> Vec<chariox_relay::protocol::RelayKernelPresence> {
    kernels
        .into_iter()
        .map(|mut kernel| {
            if let Some(name) = directory_names
                .get(&kernel.kernel_id)
                .map(|name| name.trim())
                .filter(|name| !name.is_empty())
            {
                kernel.relay_alias = Some(name.to_string());
            }
            kernel
        })
        .collect()
}

/// Kernels the relay refused because they are too old for it, by machine. They join their
/// machine's entry, whose clients show them as Update needed, and never the kernels a client can
/// reach. Cloud has them offline, so they are matched against the kernels the account still
/// links rather than the online ones.
fn update_needed_kernels(
    live_machines: &[chariox_relay::protocol::RelayMachinePresence],
    linked_kernel_ids: Option<&std::collections::BTreeSet<String>>,
) -> Vec<(String, crate::local::RemoteMachineKernel)> {
    live_machines
        .iter()
        .flat_map(|machine| {
            machine.update_needed_kernels.iter().map(|kernel| {
                (
                    machine.machine_id.clone(),
                    crate::local::RemoteMachineKernel {
                        kernel_id: kernel.kernel_id.clone(),
                        local_protocol: kernel.local_protocol,
                    },
                )
            })
        })
        .filter(|(_, kernel)| linked_kernel_ids.is_none_or(|ids| ids.contains(&kernel.kernel_id)))
        .collect()
}

/// A machine is listed for the kernels a client can reach on it. This kernel is "local" to its
/// clients, so its own machine is listed only while another kernel runs there; with Cloud
/// visibility, a machine without a visible kernel is not listed at all.
fn listed_remote_machines(
    mut machines: Vec<crate::local::RemoteMachineRecord>,
    host_machine_id: &str,
    cloud_visibility: bool,
) -> Vec<crate::local::RemoteMachineRecord> {
    machines.retain(|machine| {
        machine.kernel_count > 0 || !(cloud_visibility || machine.machine_id == host_machine_id)
    });
    machines
}

async fn validate_live_relay_kernels(
    config: &crate::config::DaemonConfig,
    known_kernel_ids: &std::collections::BTreeSet<String>,
    kernels: Vec<chariox_relay::protocol::RelayKernelPresence>,
) -> Vec<chariox_relay::protocol::RelayKernelPresence> {
    let mut validated = Vec::new();
    let mut probe_config = config.clone();
    probe_config.relay_request_timeout_ms = probe_config
        .relay_request_timeout_ms
        .min(REMOTE_INVENTORY_KERNEL_PROBE_TIMEOUT_MS);
    for kernel in kernels {
        if kernel.kernel_id == config.daemon_id {
            continue;
        }
        let is_known = known_kernel_ids.contains(&kernel.kernel_id);
        if !requires_peer_probe(is_known, config) {
            validated.push(kernel);
            continue;
        }
        let target = ClientTarget {
            daemon_id: Some(kernel.kernel_id.clone()),
            daemon_alias: None,
        };
        let reachable = matches!(
            send_peer_request_via_temporary_connection(
                &probe_config,
                target,
                RelayPeerRequest::Ping {
                    value: "inventory-probe".to_string(),
                },
            )
            .await,
            Ok(RelayPeerResponse::Pong { .. })
        );
        if reachable {
            validated.push(kernel);
        }
    }
    validated
}

fn requires_peer_probe(is_known: bool, config: &crate::config::DaemonConfig) -> bool {
    // Hosted inventory is already filtered by heartbeat freshness. Avoid a
    // redundant temporary peer admission for the same inventory refresh.
    is_known && !crate::runtime::cloud_relay_control::cloud_relay_transport_selected(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unattended_kernel_does_not_refresh_the_machine_list_on_a_timer() {
        // No client: neither the 500 s tick nor the retry after a failure asks for it.
        assert!(!inventory_refresh_wanted(false, false, true, true));
        assert!(!inventory_refresh_wanted(false, true, true, true));
        // The first subscriber starts it at once; later ones follow the timer.
        assert!(inventory_refresh_wanted(true, false, false, true));
        assert!(!inventory_refresh_wanted(true, false, false, false));
        assert!(!inventory_refresh_wanted(true, true, false, true));
        assert!(inventory_refresh_wanted(true, true, true, true));
    }

    #[test]
    fn row_2131_a_reconnecting_machine_is_looked_for_at_growing_distances() {
        let mut reads = ReconnectingReads::default();
        // Ten minutes of heartbeats, after which the machine is offline and not listed.
        let due = (1..=120).filter(|_| reads.due(true)).count();
        assert_eq!(due, 6, "after 1, 3, 7, 15, 31 and 63 heartbeats");
        assert!(!reads.due(false), "nothing is missing");
        assert!(reads.due(true), "a machine missed later is looked for soon");
        assert!(!reads.due(true));
        assert!(reads.due(true));
    }

    // MP-08 / MP-11: the home's own machine is "local" in every client; without another kernel on
    // it, it must not also appear as a remote machine with no kernels, whether or not Cloud is used.
    #[test]
    fn the_own_machine_is_listed_only_while_another_kernel_runs_on_it() {
        let machine = |machine_id: &str, kernel_count| crate::local::RemoteMachineRecord {
            directory: None,
            machine_id: machine_id.into(),
            machine_alias: None,
            os_machine_name: None,
            machine_name_chosen: false,
            display_name: machine_id.into(),
            trust_status: crate::local::RemoteMachineTrustStatus::Approved,
            presence: crate::local::RemoteMachinePresence::Online,
            pending: false,
            kernel_count,
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            kernels: Vec::new(),
        };
        let ids = |machines: Vec<crate::local::RemoteMachineRecord>| {
            machines
                .into_iter()
                .map(|machine| machine.machine_id)
                .collect::<Vec<_>>()
        };
        let listed = |cloud_visibility| {
            ids(listed_remote_machines(
                vec![machine("home", 0), machine("other", 0), machine("busy", 2)],
                "home",
                cloud_visibility,
            ))
        };
        assert_eq!(listed(false), ["other", "busy"]);
        assert_eq!(listed(true), ["busy"]);
        assert_eq!(
            ids(listed_remote_machines(
                vec![machine("home", 1)],
                "home",
                false
            )),
            ["home"],
            "a sibling kernel keeps the own machine reachable"
        );
    }

    // MP-08 / MP-10 / MP-11: a private relay's inventory is read with its own
    // token; a retained Cloud profile is not asked which targets are visible.
    #[tokio::test]
    async fn private_relay_inventory_refresh_does_not_contact_cloud() {
        let cloud = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        cloud.set_nonblocking(true).unwrap();
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("ws://127.0.0.1:1".into());
        config.relay_token = Some("synthetic-private-transport".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: format!("http://{}", cloud.local_addr().unwrap()),
            relay_url: "wss://cloud-relay".into(),
            kernel_credential: Some("synthetic-enrollment".into()),
            ..Default::default()
        });
        let refreshed = timeout(
            Duration::from_secs(3),
            refresh_remote_inventory_projection(
                DaemonConfigProjectionStore::new(config),
                RemoteRelayInventoryProjectionStore::default(),
                None,
            ),
        )
        .await;
        assert!(
            matches!(refreshed, Ok(Err(_))),
            "the unreachable private relay is the failure: {refreshed:?}"
        );
        assert!(
            cloud.accept().is_err(),
            "private inventory refresh must not reach the Cloud API"
        );
    }

    // Cloud refused the inventory read with "retry in 20 seconds": the refresh holds its
    // slot until then, so the 5-second heartbeat does not ask again inside that window.
    #[tokio::test(start_paused = true)]
    async fn a_rate_limited_inventory_refresh_waits_out_the_cloud_retry_hint() {
        let mut task = Some(tokio::spawn(run_remote_inventory_refresh(async {
            Err::<(), _>("cloud relay request failed with 429: cloud_api_code=rate_limited: Rate limit exceeded, retry in 20 seconds")
        })));
        tokio::time::sleep(Duration::from_secs(19)).await;
        assert!(
            !remote_inventory_refresh_due(1, &mut task),
            "the next heartbeat asked Cloud again inside its retry window"
        );
        tokio::time::sleep(Duration::from_secs(2)).await;
        tokio::task::yield_now().await;
        assert!(remote_inventory_refresh_due(1, &mut task));
    }

    #[tokio::test]
    async fn bounded_remote_inventory_refresh_reports_success() {
        let result = bounded_remote_inventory_refresh(
            async { Ok::<(), &'static str>(()) },
            Duration::from_secs(1),
        )
        .await;

        assert_eq!(result, RemoteInventoryRefreshResult::Refreshed);
    }

    #[tokio::test]
    async fn bounded_remote_inventory_refresh_reports_failure() {
        let result = bounded_remote_inventory_refresh(
            async { Err::<(), &'static str>("relay unavailable") },
            Duration::from_secs(1),
        )
        .await;

        assert_eq!(
            result,
            RemoteInventoryRefreshResult::Failed("relay unavailable".to_string())
        );
    }

    #[tokio::test]
    async fn bounded_remote_inventory_refresh_times_out() {
        let result = bounded_remote_inventory_refresh(
            std::future::pending::<Result<(), &'static str>>(),
            Duration::from_millis(1),
        )
        .await;

        assert_eq!(result, RemoteInventoryRefreshResult::TimedOut);
    }

    #[test]
    fn hosted_known_kernels_use_fresh_relay_inventory_without_a_peer_probe() {
        let cloud = crate::config::PersistedCloudRelayProfile {
            relay_url: "wss://cloud-relay".into(),
            ..Default::default()
        };
        let mut config = crate::config::DaemonConfig::for_tests();
        config.cloud_relay = Some(cloud);
        config.relay_url = Some("wss://cloud-relay".into());
        assert!(!requires_peer_probe(true, &config));
        assert!(!requires_peer_probe(false, &config));
        // A private relay with a retained Cloud profile has no Cloud freshness filter.
        config.relay_url = Some("ws://operator-relay:49100".into());
        assert!(requires_peer_probe(true, &config));
        assert!(!requires_peer_probe(false, &config));
        config.cloud_relay = None;
        assert!(requires_peer_probe(true, &config));
    }

    #[test]
    fn apply_directory_names_prefers_cloud_canonical_name_and_falls_back_to_relay_alias() {
        let presence =
            |id: &str, relay_alias: Option<&str>| chariox_relay::protocol::RelayKernelPresence {
                kernel_id: id.into(),
                machine_id: "m-ns".into(),
                machine_alias: Some("ns3042610".into()),
                relay_alias: relay_alias.map(Into::into),
                kernel_alias: None,
                available_providers: Vec::new(),
                provider_accounts: Vec::new(),
                capabilities: Vec::new(),
                accepting_remote_leases: false,
                leased_agent_count: 0,
                local_session_count: 0,
                public_key: format!("key-{id}"),
                local_protocol: Some(1023),
                kernel_started_at_ms: None,
            };
        let directory_names: BTreeMap<String, String> = [
            ("k-aee8".into(), "ns3042610-7 (AEE8)".into()),
            ("k-blank".into(), "   ".into()),
            ("k-unnamed".into(), "builder-4".into()),
        ]
        .into_iter()
        .collect();
        let renamed = apply_directory_names(
            vec![
                presence("k-aee8", Some("ns3042610-3 (AEE8)")),
                presence("k-fallback", Some("local-box-2")),
                presence("k-blank", Some("local-box-3")),
                presence("k-unnamed", None),
            ],
            &directory_names,
        );
        let aliases: Vec<(&str, Option<&str>)> = renamed
            .iter()
            .map(|k| (k.kernel_id.as_str(), k.relay_alias.as_deref()))
            .collect();
        assert_eq!(
            aliases,
            [
                ("k-aee8", Some("ns3042610-7 (AEE8)")),
                ("k-fallback", Some("local-box-2")),
                ("k-blank", Some("local-box-3")),
                ("k-unnamed", Some("builder-4")),
            ]
        );
    }

    // Row 437: Cloud's canonical target.name replaces the relay's ephemeral live-only
    // numbering in live_pass, falling back to the relay alias when Cloud has no name,
    // and retaining the canonical name across transient Cloud outages.
    #[tokio::test]
    async fn live_pass_applies_cloud_canonical_names_over_ephemeral_relay_aliases() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio_tungstenite::accept_async;

        let cloud_down = Arc::new(AtomicBool::new(false));
        let cloud_down_flag = Arc::clone(&cloud_down);
        let cloud_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_url = format!("http://{}", cloud_listener.local_addr().unwrap());
        let cloud_server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = cloud_listener.accept().await {
                let is_down = cloud_down_flag.load(Ordering::Acquire);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0_u8; 4096];
                    let header_end = loop {
                        let Ok(n) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let headers = String::from_utf8_lossy(&buf[..header_end]).into_owned();
                    let content_len: usize = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let Ok(n) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let first_line = headers.lines().next().unwrap_or_default();
                    let (status_line, body) = if first_line.starts_with("GET /relay/targets") {
                        if is_down {
                            (
                                "HTTP/1.1 503 Service Unavailable",
                                r#"{"error":"transient outage"}"#,
                            )
                        } else {
                            (
                                "HTTP/1.1 200 OK",
                                r#"{"targets":[
                                    {"daemonId":"k-aee8","machineId":"m-ns","name":"ns3042610-7 (AEE8)","status":"ONLINE"},
                                    {"daemonId":"k-fallback","machineId":"m-ns","status":"ONLINE"}
                                ]}"#,
                            )
                        }
                    } else if first_line.starts_with("POST /relay/token") {
                        (
                            "HTTP/1.1 200 OK",
                            r#"{"token":"synthetic-metadata-grant","expiresAt":"2030-01-01T00:00:00Z"}"#,
                        )
                    } else {
                        ("HTTP/1.1 404 Not Found", r#"{"error":"not found"}"#)
                    };
                    let reply = format!(
                        "{status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });

        let relay_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_url = format!("ws://{}", relay_listener.local_addr().unwrap());
        let relay_server = tokio::spawn(async move {
            while let Ok((stream, _)) = relay_listener.accept().await {
                tokio::spawn(async move {
                    let Ok(mut socket) = accept_async(stream).await else {
                        return;
                    };
                    let Some(Ok(Message::Text(text))) = socket.next().await else {
                        return;
                    };
                    let Ok(RelayEnvelope::ClientMetadataRequest {
                        request_id, query, ..
                    }) = serde_json::from_str(&text)
                    else {
                        return;
                    };
                    let response = match query {
                        chariox_relay::protocol::RelayMetadataQuery::ListLiveMachines => {
                            RelayEnvelope::ClientMetadataResponse {
                                request_id,
                                machines: Some(vec![
                                    chariox_relay::protocol::RelayMachinePresence {
                                        machine_id: "m-ns".into(),
                                        machine_alias: Some("ns3042610".into()),
                                        os_machine_name: None,
                                        machine_name_chosen: false,
                                        kernel_count: 2,
                                        available_providers: Vec::new(),
                                        provider_accounts: Vec::new(),
                                        update_needed_kernels: Vec::new(),
                                    },
                                ]),
                                kernels: None,
                                kernel: None,
                                error: None,
                            }
                        }
                        chariox_relay::protocol::RelayMetadataQuery::ListLiveKernelsForMachine {
                            ..
                        } => RelayEnvelope::ClientMetadataResponse {
                            request_id,
                            machines: None,
                            kernels: Some(vec![
                                chariox_relay::protocol::RelayKernelPresence {
                                    kernel_id: "k-aee8".into(),
                                    machine_id: "m-ns".into(),
                                    machine_alias: Some("ns3042610".into()),
                                    relay_alias: Some("ns3042610-3 (AEE8)".into()),
                                    kernel_alias: None,
                                    available_providers: Vec::new(),
                                    provider_accounts: Vec::new(),
                                    capabilities: vec!["kernel_gateway_v1".into()],
                                    accepting_remote_leases: false,
                                    leased_agent_count: 0,
                                    local_session_count: 0,
                                    public_key: "key-aee8".into(),
                                    local_protocol: Some(1023),
                                    kernel_started_at_ms: None,
                                },
                                chariox_relay::protocol::RelayKernelPresence {
                                    kernel_id: "k-fallback".into(),
                                    machine_id: "m-ns".into(),
                                    machine_alias: Some("ns3042610".into()),
                                    relay_alias: Some("ns3042610-4 (FALL)".into()),
                                    kernel_alias: None,
                                    available_providers: Vec::new(),
                                    provider_accounts: Vec::new(),
                                    capabilities: vec!["kernel_gateway_v1".into()],
                                    accepting_remote_leases: false,
                                    leased_agent_count: 0,
                                    local_session_count: 0,
                                    public_key: "key-fallback".into(),
                                    local_protocol: Some(1023),
                                    kernel_started_at_ms: None,
                                },
                            ]),
                            kernel: None,
                            error: None,
                        },
                        _ => return,
                    };
                    let _ = socket
                        .send(Message::Text(
                            serde_json::to_string(&response).unwrap().into(),
                        ))
                        .await;
                });
            }
        });

        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some(relay_url.clone());
        config.relay_token = Some("synthetic-runtime-token".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: cloud_url,
            relay_url,
            account_id: "account-row-437".into(),
            realm_id: "realm-row-437".into(),
            machine_id: Some("m-home".into()),
            kernel_credential: Some("synthetic-enrollment".into()),
            kernel_public_key_thumbprint: Some("synthetic-thumbprint".into()),
            ..Default::default()
        });

        let projection = RemoteRelayInventoryProjectionStore::default();
        let first = live_pass(&config, &projection, None).await.unwrap();
        let first_by_id: BTreeMap<_, _> = first
            .remote_kernels
            .iter()
            .map(|k| (k.kernel_id.as_str(), k.relay_alias.as_deref()))
            .collect();
        assert_eq!(
            first_by_id.get("k-aee8"),
            Some(&Some("ns3042610-7 (AEE8)")),
            "Cloud canonical target.name must override ephemeral relay alias"
        );
        assert_eq!(
            first_by_id.get("k-fallback"),
            Some(&Some("ns3042610-4 (FALL)")),
            "relay alias remains the fallback when Cloud omits target.name"
        );

        // Transient Cloud directory blip: cached canonical names stay in use.
        cloud_down.store(true, Ordering::Release);
        let second = live_pass(&config, &projection, None).await.unwrap();
        let second_by_id: BTreeMap<_, _> = second
            .remote_kernels
            .iter()
            .map(|k| (k.kernel_id.as_str(), k.relay_alias.as_deref()))
            .collect();
        assert_eq!(
            second_by_id.get("k-aee8"),
            Some(&Some("ns3042610-7 (AEE8)")),
            "cached canonical target.name must survive a transient Cloud outage"
        );

        cloud_server.abort();
        relay_server.abort();
    }
}
