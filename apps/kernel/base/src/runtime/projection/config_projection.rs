// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::config::{DaemonConfig, EventGeneratorManagementTarget};
use crate::error::DaemonError;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use tokio::sync::Notify;

#[derive(Clone)]
pub struct DaemonConfigProjectionStore {
    config: Arc<StdMutex<DaemonConfig>>,
    /// A renewed token the durable save has not caught up with. App configuration published
    /// meanwhile still carries the previous token: it must not take the renewal back.
    renewal: Arc<StdMutex<Option<PendingRenewal>>>,
    observers: Arc<StdMutex<Vec<ConfigObserver>>>,
    change_sequence: Arc<AtomicU64>,
    notify: Arc<Notify>,
    cloud_machine_notices_generation: Arc<AtomicU64>,
    cloud_machine_notices_wake: Arc<Notify>,
}

struct PendingRenewal {
    token: String,
    profile: crate::config::PersistedCloudRelayProfile,
    /// The transport and removal state the renewal was installed over. Only a config that still
    /// carries exactly these is a stale publish of the same state; anything else is a decision
    /// (a private relay, a recorded owner removal, a saved token) that the renewal must not undo.
    base_relay_url: Option<String>,
    base_relay_token: Option<String>,
    base_profile: Option<crate::config::PersistedCloudRelayProfile>,
    /// Earlier renewals of this chain whose saves have not landed, oldest first. A save of one
    /// of them moves the baseline forward; it does not end the newer renewal.
    unsaved_earlier: Vec<(String, String)>,
}

impl PendingRenewal {
    fn matches_baseline(&self, config: &DaemonConfig) -> bool {
        config.relay_url == self.base_relay_url
            && config.relay_token == self.base_relay_token
            && config.cloud_relay == self.base_profile
    }
}

/// Enrollment and route must both match unless a tracked renewal explicitly moves the route.
pub fn same_cloud_enrollment(
    left: &crate::config::PersistedCloudRelayProfile,
    right: &crate::config::PersistedCloudRelayProfile,
) -> bool {
    let normalized = |profile: &crate::config::PersistedCloudRelayProfile| {
        let mut profile = profile.clone();
        profile.token_expires_at_ms = None;
        profile.kernel_removal_pending = false;
        profile
    };
    normalized(left) == normalized(right)
}

/// Called on the updating thread, after the new config is visible and no lock is held.
type ConfigObserver = Arc<dyn Fn(&DaemonConfig) + Send + Sync>;

impl DaemonConfigProjectionStore {
    pub fn new(config: DaemonConfig) -> Self {
        Self {
            config: Arc::new(StdMutex::new(config)),
            renewal: Arc::new(StdMutex::new(None)),
            observers: Arc::new(StdMutex::new(Vec::new())),
            change_sequence: Arc::new(AtomicU64::new(0)),
            notify: Arc::new(Notify::new()),
            cloud_machine_notices_generation: Arc::new(AtomicU64::new(0)),
            cloud_machine_notices_wake: Arc::new(Notify::new()),
        }
    }

    pub fn cloud_machine_notices_generation(&self) -> u64 {
        self.cloud_machine_notices_generation
            .load(Ordering::Acquire)
    }

    /// The kernel's Cloud enrollment or machine state changed: wake this kernel's machine-notice
    /// watcher without disturbing any other kernel instance in the same process.
    pub fn wake_cloud_machine_notices(&self) {
        self.cloud_machine_notices_generation
            .fetch_add(1, Ordering::AcqRel);
        self.cloud_machine_notices_wake.notify_waiters();
    }

    pub async fn wait_for_cloud_machine_notices_wake(&self, seen_generation: u64) {
        loop {
            let mut notified = std::pin::pin!(self.cloud_machine_notices_wake.notified());
            // Register before re-checking the counter so a wake between the check and await
            // cannot be missed.
            notified.as_mut().enable();
            if self.cloud_machine_notices_generation() != seen_generation {
                return;
            }
            notified.await;
        }
    }

    pub fn change_sequence(&self) -> u64 {
        self.change_sequence.load(Ordering::SeqCst)
    }

    pub async fn wait_for_change_after(&self, sequence: u64) {
        loop {
            let mut notified = std::pin::pin!(self.notify.notified());
            // Register before re-checking the sequence so a wake between the check and await
            // cannot be missed.
            notified.as_mut().enable();
            if self.change_sequence() != sequence {
                return;
            }
            notified.await;
        }
    }

    pub fn is_same_store_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.config, &other.config)
    }

    pub fn snapshot(&self) -> DaemonConfig {
        self.config
            .lock()
            .expect("daemon config projection lock should not be poisoned")
            .clone()
    }

    pub fn set_runtime_mcp_port(&self, port: u16) {
        self.config
            .lock()
            .expect("daemon config projection lock should not be poisoned")
            .runtime_mcp_port = port;
    }

    pub fn local_owner_user_id(&self) -> String {
        self.config
            .lock()
            .expect("daemon config projection lock should not be poisoned")
            .owner_user_id()
            .unwrap_or(crate::session::DEFAULT_LOCAL_USER_ID)
            .to_owned()
    }

    /// Pre-enrollment rooms keep their member identity after the owner enrolls.
    pub fn room_member_user_id_in(&self, room_owner: &str, user_id: &str) -> String {
        room_member_user_id_in(
            &self.config.lock().expect("daemon config projection lock"),
            room_owner,
            user_id,
        )
    }

    /// Whether this login is the person's whose kernel this is, not a guest's.
    pub fn is_the_kernel_owners_login(&self, user_id: &str) -> bool {
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        self.room_member_user_id_in(owner, user_id) == owner
    }

    pub fn workflow_invoker_matches(
        &self,
        kernel_id: &str,
        room_owner: &str,
        user_id: &str,
        invoker: &str,
    ) -> bool {
        let config = self.config.lock().expect("daemon config projection lock");
        config.daemon_id == kernel_id
            && room_member_user_id_in(&config, room_owner, user_id)
                == room_member_user_id_in(&config, room_owner, invoker)
    }

    /// The enrolled owner, or the `local` identity this owner's pre-enrollment rooms keep: the
    /// terminal reaches those under `local` for membership.
    pub fn is_kernel_owner(&self, kernel_id: &str, user_id: &str) -> bool {
        let config = self.config.lock().expect("daemon config projection lock");
        config.daemon_id == kernel_id
            && (user_id == crate::session::DEFAULT_LOCAL_USER_ID
                || config.owner_user_id() == Some(user_id))
    }

    /// Installs a renewed Cloud relay token where the connector and every other relay sender read
    /// it, without the app lock: a durable write stalled on a slow disk must not hold back
    /// reauthentication. The durable write follows; `previous` is the snapshot the renewal was
    /// requested for, so a renewal for a replaced enrollment is refused.
    pub fn install_cloud_relay_renewal(
        &self,
        previous: &DaemonConfig,
        profile: crate::config::PersistedCloudRelayProfile,
        token: String,
    ) -> Result<(), DaemonError> {
        let installed = {
            let mut config = self
                .config
                .lock()
                .expect("daemon config projection lock should not be poisoned");
            let unchanged = config.relay_url == previous.relay_url
                && config.relay_token == previous.relay_token
                && config.relay_public_key == previous.relay_public_key
                && config.host_machine_id == previous.host_machine_id
                && config.cloud_relay == previous.cloud_relay;
            if !unchanged {
                return Err(DaemonError::LocalTransport {
                    operation: "install renewed relay token",
                    message: "relay configuration changed during renewal; retry with the current configuration".into(),
                });
            }
            let mut candidate = config.clone();
            candidate.relay_url = Some(profile.relay_url.clone());
            candidate.relay_token = Some(token.clone());
            candidate.cloud_relay = Some(profile.clone());
            candidate.validate()?;
            *config = candidate;
            let mut pending = self
                .renewal
                .lock()
                .expect("daemon config renewal lock should not be poisoned");
            // Renewals chained over unsaved ones keep the first baseline: it is what the app and
            // the disk still carry until a save lands.
            if let Some(chain) = pending.as_mut() {
                chain.unsaved_earlier.push((
                    std::mem::replace(&mut chain.token, token),
                    std::mem::replace(&mut chain.profile, profile).relay_url,
                ));
            } else {
                *pending = Some(PendingRenewal {
                    token,
                    profile,
                    base_relay_url: previous.relay_url.clone(),
                    base_relay_token: previous.relay_token.clone(),
                    base_profile: previous.cloud_relay.clone(),
                    unsaved_earlier: Vec::new(),
                });
            }
            config.clone()
        };
        self.notify_observers(&installed);
        Ok(())
    }

    pub fn set_cloud_store_url(
        &self,
        expected: &crate::config::PersistedCloudRelayProfile,
        store_url: Option<String>,
    ) {
        let updated = {
            let mut config = self
                .config
                .lock()
                .expect("daemon config projection lock should not be poisoned");
            let matches = config.cloud_relay.as_ref().is_some_and(|current| {
                !current.kernel_unlinked && same_cloud_enrollment(current, expected)
            });
            if !matches || config.cloud_store_url == store_url {
                return;
            }
            config.cloud_store_url = store_url;
            config.clone()
        };
        self.notify_observers(&updated);
    }

    pub fn set_cloud_event_service(
        &self,
        expected: &crate::config::PersistedCloudRelayProfile,
        pair: &crate::config::event_service::CloudEventServicePair,
    ) {
        let Ok(validated) = crate::config::event_service::parse_cloud_event_service_pair(
            &pair.delivery_url,
            &pair.registry_url,
        ) else {
            return;
        };
        let updated = {
            let mut config = self
                .config
                .lock()
                .expect("daemon config projection lock should not be poisoned");
            let Some(current) = config.cloud_relay.as_ref() else {
                return;
            };
            if current.kernel_unlinked
                || !same_cloud_enrollment(current, expected)
                || !crate::runtime::cloud_relay_control::cloud_relay_transport_selected(&config)
            {
                return;
            }
            let api_url = Some(current.api_url.clone());
            let delivery = Some(validated.delivery_url);
            let registry = Some(validated.registry_url);
            if config.cloud_event_service_api_url == api_url
                && config.cloud_event_delivery_url == delivery
                && config.cloud_event_registry_url == registry
            {
                return;
            }
            config.cloud_event_service_api_url = api_url;
            config.cloud_event_delivery_url = delivery.clone();
            config.cloud_event_registry_url = registry.clone();
            if !config.event_service_env_override {
                config.event_delivery_url = delivery;
                config.event_registry_url = registry;
            }
            config.clone()
        };
        self.notify_observers(&updated);
    }

    /// Asked under the app lock. The projected address can change repeatedly while
    /// the first save waits. Only the exact durable baseline may be overwritten.
    pub fn can_save_renewal(&self, token: &str, config: &DaemonConfig) -> bool {
        let pending = self
            .renewal
            .lock()
            .expect("daemon config renewal lock should not be poisoned");
        pending.as_ref().is_some_and(|chain| {
            chain.matches_baseline(config)
                && (chain.token == token
                    || chain
                        .unsaved_earlier
                        .iter()
                        .any(|(earlier, _)| earlier == token))
        })
    }

    fn notify_observers(&self, config: &DaemonConfig) {
        self.change_sequence.fetch_add(1, Ordering::SeqCst);
        self.notify.notify_waiters();
        let observers = self
            .observers
            .lock()
            .expect("daemon config observers lock should not be poisoned")
            .clone();
        for observer in observers {
            observer(config);
        }
    }

    pub fn update(&self, mut config: DaemonConfig) {
        let enrollment_changed = {
            let mut projected = self
                .config
                .lock()
                .expect("daemon config projection lock should not be poisoned");
            let mut pending = self
                .renewal
                .lock()
                .expect("daemon config renewal lock should not be poisoned");
            if let Some(renewal) = pending.as_mut() {
                let saved_earlier = renewal.unsaved_earlier.iter().position(|(token, url)| {
                    if config.relay_token.as_ref() != Some(token)
                        || config.relay_url.as_ref() != Some(url)
                    {
                        return false;
                    }
                    let mut expected = renewal.profile.clone();
                    expected.relay_url = url.clone();
                    config.cloud_relay.as_ref().is_some_and(|profile| {
                        same_cloud_enrollment(profile, &expected) && !profile.kernel_removal_pending
                    })
                });
                if let Some(position) = saved_earlier {
                    renewal.base_relay_url = config.relay_url.clone();
                    renewal.base_relay_token = config.relay_token.clone();
                    renewal.base_profile = config.cloud_relay.clone();
                    renewal.unsaved_earlier.drain(..=position);
                }
                if renewal.matches_baseline(&config) {
                    config.relay_url = Some(renewal.profile.relay_url.clone());
                    config.relay_token = Some(renewal.token.clone());
                    config.cloud_relay = Some(renewal.profile.clone());
                } else {
                    *pending = None;
                }
            }
            let changed = projected.cloud_relay != config.cloud_relay;
            *projected = config.clone();
            changed
        };
        if enrollment_changed {
            self.wake_cloud_machine_notices();
        }
        self.notify_observers(&config);
    }

    /// Runs `observer` inside every later `update`, before the caller of `update` goes on. A revocation that must take
    /// effect before its own reply (a logout) cannot wait for a poll of the snapshot.
    pub fn observe_updates(&self, observer: impl Fn(&DaemonConfig) + Send + Sync + 'static) {
        self.observers
            .lock()
            .expect("daemon config observers lock should not be poisoned")
            .push(Arc::new(observer));
    }

    /// Remember the management URL the registry gave for a generator, keeping any target the
    /// operator configured.
    pub fn merge_event_generator_management_target(
        &self,
        generator_id: &str,
        resolved: EventGeneratorManagementTarget,
    ) {
        self.config
            .lock()
            .expect("daemon config projection lock should not be poisoned")
            .event_generator_management_targets
            .entry(generator_id.to_string())
            .or_insert(resolved);
    }
}

fn room_member_user_id_in(config: &DaemonConfig, room_owner: &str, user_id: &str) -> String {
    if room_owner == crate::session::DEFAULT_LOCAL_USER_ID
        && !user_id.is_empty()
        && config.owner_user_id() == Some(user_id)
    {
        crate::session::DEFAULT_LOCAL_USER_ID.into()
    } else {
        user_id.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enrolled() -> DaemonConfig {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".into());
        config.relay_token = Some("first".into());
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            relay_url: "wss://relay.example.test".into(),
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("enrollment".into()),
            token_expires_at_ms: Some(1_000),
            ..Default::default()
        });
        config
    }

    fn renewed_profile(config: &DaemonConfig) -> crate::config::PersistedCloudRelayProfile {
        let mut profile = config.cloud_relay.clone().unwrap();
        profile.token_expires_at_ms = Some(9_000);
        profile
    }

    /// Row 563 review: an app configuration write that stalled on the disk publishes the config it
    /// read before the renewal. It must not take the renewed token back out of the projection.
    #[test]
    fn unrelated_app_config_publish_keeps_an_unsaved_renewal() {
        let config = enrolled();
        let projection = DaemonConfigProjectionStore::new(config.clone());
        projection
            .install_cloud_relay_renewal(&config, renewed_profile(&config), "renewed".into())
            .unwrap();
        let mut stale = config.clone();
        stale.runtime_mcp_port = 4321;
        projection.update(stale);
        let seen = projection.snapshot();
        assert_eq!(seen.relay_token.as_deref(), Some("renewed"));
        assert_eq!(seen.cloud_relay.unwrap().token_expires_at_ms, Some(9_000));
        assert_eq!(seen.runtime_mcp_port, 4321);
    }

    /// Row 563 review: a private relay chosen, or an owner removal recorded, while a renewal is
    /// unsaved are decisions, not stale publishes: the renewal must not take them back.
    #[test]
    fn a_private_relay_or_a_recorded_removal_ends_the_overlay() {
        let config = enrolled();
        let projection = DaemonConfigProjectionStore::new(config.clone());
        projection
            .install_cloud_relay_renewal(&config, renewed_profile(&config), "renewed".into())
            .unwrap();
        let mut private = config.clone();
        private.relay_url = Some("ws://127.0.0.1:9010".into());
        private.relay_token = Some("private".into());
        projection.update(private);
        let seen = projection.snapshot();
        assert_eq!(seen.relay_url.as_deref(), Some("ws://127.0.0.1:9010"));
        assert_eq!(seen.relay_token.as_deref(), Some("private"));

        let projection = DaemonConfigProjectionStore::new(config.clone());
        projection
            .install_cloud_relay_renewal(&config, renewed_profile(&config), "renewed".into())
            .unwrap();
        let mut removed = config.clone();
        removed.relay_token = None;
        removed.cloud_relay.as_mut().unwrap().kernel_removal_pending = true;
        removed.cloud_relay.as_mut().unwrap().token_expires_at_ms = None;
        projection.update(removed);
        let seen = projection.snapshot();
        assert_eq!(seen.relay_token, None);
        assert!(seen.cloud_relay.unwrap().kernel_removal_pending);
    }

    /// Row 563 review: a second renewal installed over an unsaved first one must not make the
    /// first renewal's baseline the new "saved" config.
    #[test]
    fn chained_unsaved_renewals_keep_the_durable_baseline() {
        let mut config = enrolled();
        config.cloud_relay.as_mut().unwrap().kernel_removal_pending = true;
        config.relay_token = None;
        let projection = DaemonConfigProjectionStore::new(config.clone());
        let mut first = renewed_profile(&config);
        first.kernel_removal_pending = false;
        projection
            .install_cloud_relay_renewal(&config, first, "t1".into())
            .unwrap();
        let mut second = renewed_profile(&config);
        second.kernel_removal_pending = false;
        second.token_expires_at_ms = Some(19_000);
        projection
            .install_cloud_relay_renewal(&projection.snapshot(), second, "t2".into())
            .unwrap();
        assert!(projection.can_save_renewal("t2", &config));
        let mut unrelated = config.clone();
        unrelated.runtime_mcp_port = 4321;
        projection.update(unrelated);
        let seen = projection.snapshot();
        assert_eq!(seen.relay_token.as_deref(), Some("t2"));
        assert_eq!(seen.runtime_mcp_port, 4321);
    }

    #[test]
    fn the_saved_renewal_or_a_replaced_enrollment_ends_the_overlay() {
        let config = enrolled();
        let projection = DaemonConfigProjectionStore::new(config.clone());
        projection
            .install_cloud_relay_renewal(&config, renewed_profile(&config), "renewed".into())
            .unwrap();
        let mut saved = config.clone();
        saved.relay_token = Some("renewed".into());
        saved.cloud_relay = Some(renewed_profile(&config));
        projection.update(saved.clone());
        let mut later = config.clone();
        later.relay_token = Some("first".into());
        projection.update(later);
        assert_eq!(projection.snapshot().relay_token.as_deref(), Some("first"));

        projection
            .install_cloud_relay_renewal(
                &projection.snapshot(),
                renewed_profile(&config),
                "again".into(),
            )
            .unwrap();
        let mut relinked = config.clone();
        relinked.cloud_relay.as_mut().unwrap().kernel_credential = Some("other".into());
        projection.update(relinked);
        assert_eq!(projection.snapshot().relay_token.as_deref(), Some("first"));
    }

    #[test]
    fn install_cloud_relay_renewal_validates_before_updating_projection_or_notifying() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        std::env::set_var(crate::provider::DEV_STUB_ENV, "1");

        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("ws://127.0.0.1:47000".into());
        config.relay_token = Some("private-token".into());
        let projection = DaemonConfigProjectionStore::new(config.clone());
        let notifications = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let notifications_hook = Arc::clone(&notifications);
        projection.observe_updates(move |_| {
            notifications_hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });

        let hosted = crate::config::PersistedCloudRelayProfile {
            relay_url: "wss://relay.example.test".into(),
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("enrollment".into()),
            token_expires_at_ms: Some(9_000),
            ..Default::default()
        };
        let err = projection
            .install_cloud_relay_renewal(&config, hosted, "renewed".into())
            .expect_err("hosted renewal must fail validation when dev-stub is enabled");
        assert!(matches!(
            err,
            DaemonError::InvalidConfig {
                field: crate::provider::DEV_STUB_ENV,
                ..
            }
        ));
        assert_eq!(
            notifications.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "failed renewal must not notify observers"
        );
        let after = projection.snapshot();
        assert_eq!(after.relay_url.as_deref(), Some("ws://127.0.0.1:47000"));
        assert_eq!(after.relay_token.as_deref(), Some("private-token"));
        assert_eq!(after.cloud_relay, None);
    }

    #[tokio::test]
    async fn row_3373_wait_for_change_after_does_not_miss_notify_before_await() {
        let mut config = DaemonConfig::for_tests();
        let profile = crate::config::PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test".into(),
            relay_url: "wss://relay.example.test".into(),
            account_id: "acct-1".into(),
            realm_id: "realm-1".into(),
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("synthetic-grant".into()),
            ..Default::default()
        };
        config.relay_url = Some(profile.relay_url.clone());
        config.relay_token = Some("synthetic-token".into());
        config.cloud_relay = Some(profile.clone());
        let projection = DaemonConfigProjectionStore::new(config);

        // Case 1: set_cloud_event_service fires before wait_for_change_after is polled.
        let seq_before = projection.change_sequence();
        projection.set_cloud_event_service(
            &profile,
            &crate::config::event_service::CloudEventServicePair {
                delivery_url: "https://events-1.example.test/ws".into(),
                registry_url: "https://registry-1.example.test".into(),
            },
        );
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            projection.wait_for_change_after(seq_before),
        )
        .await
        .expect("wait_for_change_after must return immediately when sequence already advanced");

        // Case 2: future is polled once (registering via enable()), then update fires before next poll.
        use std::future::Future;
        let seq_armed = projection.change_sequence();
        let mut wait = Box::pin(projection.wait_for_change_after(seq_armed));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(
            wait.as_mut().poll(&mut cx).is_pending(),
            "wait should register and pend before update"
        );
        projection.set_cloud_event_service(
            &profile,
            &crate::config::event_service::CloudEventServicePair {
                delivery_url: "https://events-2.example.test/ws".into(),
                registry_url: "https://registry-2.example.test".into(),
            },
        );
        tokio::time::timeout(std::time::Duration::from_secs(1), wait)
            .await
            .expect("wait_for_change_after must not miss wake fired while armed");
    }
}
