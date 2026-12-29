// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel-owned, ephemeral user-domain instances. No Session or Room exists
//! for these identifiers. Owner checks are repeated for every lookup/close.
use super::app_views::AppViewBinding;
use crate::local::{AppRequestErrorCode, UserAppView};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

/// A view a client renders itself ends when its client stops renewing: a
/// closed or crashed tab never gets to close its view.
pub const CLIENT_LEASE: Duration = Duration::from_secs(60);

/// A view an assistant opens has no rendering client sending `chariox.lease`
/// heartbeats between turns; keep it alive across multi-minute gaps while
/// still reaping abandoned handles automatically.
pub const ASSISTANT_LEASE: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy)]
struct ViewLease {
    deadline: Instant,
    duration: Duration,
}

#[derive(Default)]
struct ToolReadClassification {
    /// Verified `idempotentTools` that belong to a group that only reads.
    read_only_idempotent: HashSet<String>,
    /// Tools of a signed group that only reads (even when not declared idempotent).
    read_only: HashSet<String>,
}

#[derive(Default)]
struct Registry {
    views: BTreeMap<String, (AppViewBinding, UserAppView)>,
    cursors: HashMap<String, u64>,
    /// View id to its active lease deadline and renewal duration.
    leases: HashMap<String, ViewLease>,
    /// The tools of the signed groups that only read, keyed by `(owner, installation, generation)`.
    tool_reads: HashMap<(String, String, u64), Arc<ToolReadClassification>>,
    stopped: bool,
}

impl Registry {
    fn remove_view(&mut self, owner: &str, id: &str) -> Option<AppViewBinding> {
        if self.stopped || self.views.get(id).is_none_or(|(b, _)| b.owner != owner) {
            return None;
        }
        let (binding, _) = self.views.remove(id)?;
        self.leases.remove(id);
        let still_referenced = self.views.values().any(|(b, _)| {
            b.owner == binding.owner
                && b.installation == binding.installation
                && b.generation == binding.generation
        });
        if !still_referenced {
            self.tool_reads.remove(&(
                binding.owner.clone(),
                binding.installation.clone(),
                binding.generation,
            ));
        }
        *self.cursors.entry(owner.into()).or_default() += 1;
        Some(binding)
    }
}

#[derive(Clone, Default)]
pub struct UserAppViews {
    registry: Arc<Mutex<Registry>>,
    changed: Arc<tokio::sync::Notify>,
}

impl UserAppViews {
    pub fn open(
        &self,
        owner: &str,
        binding: AppViewBinding,
        label: &str,
    ) -> Result<UserAppView, AppRequestErrorCode> {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        if registry.stopped {
            return Err(AppRequestErrorCode::Conflict);
        }
        if registry.views.len() >= 128
            || registry
                .views
                .values()
                .filter(|(b, _)| b.owner == owner)
                .count()
                >= 32
        {
            return Err(AppRequestErrorCode::LimitExceeded);
        }
        let id = format!("user-app-{:032x}", rand::random::<u128>());
        let view = UserAppView {
            view_id: id.clone(),
            installation_id: binding.installation.clone(),
            generation: binding.generation.to_string(),
            origin: format!("https://app.{label}.invalid"),
        };
        registry.views.insert(id, (binding, view.clone()));
        *registry.cursors.entry(owner.into()).or_default() += 1;
        drop(registry);
        self.changed.notify_waiters();
        Ok(view)
    }

    /// Records verified read-only tool classifications for `(owner, installation, generation)`.
    pub fn remember_tool_read_classification(
        &self,
        owner: &str,
        installation: &str,
        generation: u64,
        read_only_idempotent: HashSet<String>,
        read_only: HashSet<String>,
    ) {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let key = (owner.to_owned(), installation.to_owned(), generation);
        if read_only_idempotent.is_empty() && read_only.is_empty() {
            registry.tool_reads.remove(&key);
        } else {
            registry.tool_reads.insert(
                key,
                Arc::new(ToolReadClassification {
                    read_only_idempotent,
                    read_only,
                }),
            );
        }
    }

    /// Returns `true` only when `method` is verified as BOTH `idempotentTools` AND
    /// part of a group that only reads in the signed release.
    pub fn is_verified_read_only_idempotent(
        &self,
        owner: &str,
        installation: &str,
        generation: u64,
        method: &str,
    ) -> bool {
        let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        registry
            .tool_reads
            .get(&(owner.to_owned(), installation.to_owned(), generation))
            .is_some_and(|class| class.read_only_idempotent.contains(method))
    }

    /// Returns `true` when `method` is in a group that only reads in the signed release.
    pub fn is_verified_read_only(
        &self,
        owner: &str,
        installation: &str,
        generation: u64,
        method: &str,
    ) -> bool {
        let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        registry
            .tool_reads
            .get(&(owner.to_owned(), installation.to_owned(), generation))
            .is_some_and(|class| class.read_only.contains(method))
    }

    /// Starts the client lease of a view the client renders itself.
    pub fn lease(&self, owner: &str, id: &str, now: Instant) -> bool {
        self.lease_for(owner, id, now, CLIENT_LEASE)
    }

    /// Starts a lease of `duration` for a view (e.g. `CLIENT_LEASE` for a
    /// client tab, `ASSISTANT_LEASE` for a headless assistant handle).
    pub fn lease_for(&self, owner: &str, id: &str, now: Instant, duration: Duration) -> bool {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        if registry.views.get(id).is_none_or(|(b, _)| b.owner != owner) {
            return false;
        }
        registry.leases.insert(
            id.into(),
            ViewLease {
                deadline: now + duration,
                duration,
            },
        );
        true
    }

    /// Extends a leased view for its owner by its own lease duration; a view
    /// without a lease keeps none.
    pub fn renew(&self, owner: &str, id: &str, now: Instant) -> bool {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        if registry.views.get(id).is_none_or(|(b, _)| b.owner != owner) {
            return false;
        }
        registry
            .leases
            .get_mut(id)
            .map(|lease| lease.deadline = now + lease.duration)
            .is_some()
    }

    /// When the view's lease lapses; `None` once the view is gone or unleased.
    pub fn lease_deadline(&self, id: &str) -> Option<Instant> {
        let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        registry
            .views
            .contains_key(id)
            .then(|| registry.leases.get(id).map(|lease| lease.deadline))?
    }

    /// Duration of the view's active lease, if leased.
    pub fn lease_duration(&self, id: &str) -> Option<Duration> {
        let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        registry
            .views
            .contains_key(id)
            .then(|| registry.leases.get(id).map(|lease| lease.duration))?
    }

    pub fn get(&self, owner: &str, id: &str) -> Option<(AppViewBinding, UserAppView)> {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .views
            .get(id)
            .filter(|(b, _)| b.owner == owner)
            .cloned()
    }

    pub fn list(&self, owner: &str) -> Vec<UserAppView> {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .views
            .values()
            .filter(|(b, _)| b.owner == owner)
            .map(|(_, v)| v.clone())
            .collect()
    }

    pub fn has_open_view(&self, owner: &str, installation: &str) -> bool {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .views
            .values()
            .any(|(b, _)| b.owner == owner && b.installation == installation)
    }

    /// Binds a view to another release generation.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_generation(&self, owner: &str, id: &str, generation: u64) -> bool {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let Some((binding, view)) = registry.views.get_mut(id) else {
            return false;
        };
        if binding.owner != owner {
            return false;
        }
        binding.generation = generation;
        view.generation = generation.to_string();
        *registry.cursors.entry(owner.into()).or_default() += 1;
        drop(registry);
        self.changed.notify_waiters();
        true
    }

    pub fn close(&self, owner: &str, id: &str) -> bool {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let closed = registry.remove_view(owner, id).is_some();
        drop(registry);
        if closed {
            self.changed.notify_waiters();
        }
        closed
    }

    pub fn record_change(&self, owner: &str) {
        *self
            .registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cursors
            .entry(owner.into())
            .or_default() += 1;
        self.changed.notify_waiters();
    }

    pub fn shutdown(&self) -> Vec<String> {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        registry.stopped = true;
        let records = std::mem::take(&mut registry.views);
        for (binding, _) in records.values() {
            *registry.cursors.entry(binding.owner.clone()).or_default() += 1;
        }
        registry.leases.clear();
        registry.tool_reads.clear();
        drop(registry);
        self.changed.notify_waiters();
        records.into_keys().collect()
    }

    pub fn cursor(&self, owner: &str) -> u64 {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cursors
            .get(owner)
            .copied()
            .unwrap_or(0)
    }

    pub async fn wait(&self, owner: &str, after: u64) {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.cursor(owner) != after {
                return;
            }
            notified.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(owner: &str) -> AppViewBinding {
        AppViewBinding {
            owner: owner.into(),
            installation: "todo".into(),
            generation: 1,
            panel: Default::default(),
            logical_tab: None,
        }
    }

    #[test]
    fn idempotent_tools_are_scoped_to_owner_and_cleared_on_close() {
        let views = UserAppViews::default();
        let read_idem = HashSet::from([
            "camera_preview_frame".to_owned(),
            "camera_status".to_owned(),
        ]);
        let read_only = HashSet::from([
            "camera_preview_frame".to_owned(),
            "camera_status".to_owned(),
            "camera_info".to_owned(),
        ]);
        views.remember_tool_read_classification("alice", "todo", 1, read_idem, read_only);
        let view = views.open("alice", binding("alice"), "camera").unwrap();
        assert!(views.is_verified_read_only_idempotent("alice", "todo", 1, "camera_preview_frame"));
        assert!(!views.is_verified_read_only_idempotent("alice", "todo", 1, "camera_info"));
        assert!(views.is_verified_read_only("alice", "todo", 1, "camera_info"));
        assert!(!views.is_verified_read_only_idempotent("alice", "todo", 1, "create_todo"));
        assert!(!views.is_verified_read_only("alice", "todo", 1, "create_todo"));
        assert!(!views.is_verified_read_only_idempotent("bob", "todo", 1, "camera_preview_frame"));
        assert!(!views.is_verified_read_only_idempotent(
            "alice",
            "todo",
            2,
            "camera_preview_frame"
        ));
        assert!(views.close("alice", &view.view_id));
        assert!(!views.is_verified_read_only_idempotent(
            "alice",
            "todo",
            1,
            "camera_preview_frame"
        ));
    }

    #[test]
    fn an_update_rebinds_a_view_to_the_new_generation_for_its_owner_only() {
        let views = UserAppViews::default();
        let view = views.open("alice", binding("alice"), "a").unwrap();
        let before = views.cursor("alice");
        assert!(!views.set_generation("bob", &view.view_id, 9));
        assert!(views.set_generation("alice", &view.view_id, 9));
        let (bound, listed) = views.get("alice", &view.view_id).unwrap();
        assert_eq!((bound.generation, listed.generation.as_str()), (9, "9"));
        assert_eq!(views.cursor("alice"), before + 1);
    }

    #[test]
    fn a_leased_view_lapses_unless_its_client_renews_it() {
        let views = UserAppViews::default();
        let start = Instant::now();
        let view = views.open("alice", binding("alice"), "a").unwrap();
        assert_eq!(
            views.lease_deadline(&view.view_id),
            None,
            "a view has no lease until its client takes one"
        );
        assert!(
            !views.renew("alice", &view.view_id, start),
            "renewing never creates a lease"
        );
        assert!(
            !views.lease("bob", &view.view_id, start),
            "only the owner leases the view"
        );
        assert!(views.lease("alice", &view.view_id, start));
        assert_eq!(
            views.lease_deadline(&view.view_id),
            Some(start + CLIENT_LEASE)
        );
        let later = start + CLIENT_LEASE / 2;
        assert!(!views.renew("bob", &view.view_id, later));
        assert!(views.renew("alice", &view.view_id, later));
        assert_eq!(
            views.lease_deadline(&view.view_id),
            Some(later + CLIENT_LEASE)
        );
        assert!(views.close("alice", &view.view_id));
        assert_eq!(views.lease_deadline(&view.view_id), None);
        assert_eq!(views.lease_duration(&view.view_id), None);
        assert!(
            !views.renew("alice", &view.view_id, later),
            "a closed view cannot be renewed"
        );
    }

    #[test]
    fn an_assistant_leased_view_keeps_and_renews_its_longer_duration() {
        let views = UserAppViews::default();
        let start = Instant::now();
        let view = views.open("alice", binding("alice"), "a").unwrap();
        assert!(views.lease_for("alice", &view.view_id, start, ASSISTANT_LEASE));
        assert_eq!(views.lease_duration(&view.view_id), Some(ASSISTANT_LEASE));
        assert_eq!(
            views.lease_deadline(&view.view_id),
            Some(start + ASSISTANT_LEASE)
        );
        let later = start + CLIENT_LEASE * 2;
        assert!(views.renew("alice", &view.view_id, later));
        assert_eq!(
            views.lease_deadline(&view.view_id),
            Some(later + ASSISTANT_LEASE)
        );
    }

    #[test]
    fn shutdown_revokes_instances_and_refuses_new_open() {
        let views = UserAppViews::default();
        let view = views.open("alice", binding("alice"), "a").unwrap();
        assert_eq!(views.shutdown(), vec![view.view_id.clone()]);
        assert!(views.get("alice", &view.view_id).is_none());
        assert!(views.open("alice", binding("alice"), "a").is_err());
    }

    #[tokio::test]
    async fn owner_scope_lifecycle_limits_and_subscription() {
        let views = UserAppViews::default();
        let view = views.open("alice", binding("alice"), "a").unwrap();
        assert!(views.get("bob", &view.view_id).is_none());
        assert!(!views.close("bob", &view.view_id));
        assert!(views.list("bob").is_empty());
        assert_eq!(views.cursor("bob"), 0);
        let waiter = {
            let views = views.clone();
            tokio::spawn(async move { views.wait("alice", 1).await })
        };
        views.close("alice", &view.view_id);
        tokio::time::timeout(std::time::Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap();
        assert!(views.get("alice", &view.view_id).is_none());
        for _ in 0..32 {
            views.open("alice", binding("alice"), "a").unwrap();
        }
        assert_eq!(
            views.open("alice", binding("alice"), "a"),
            Err(AppRequestErrorCode::LimitExceeded)
        );
    }
}
