//! Kernel-owned, ephemeral user-domain instances. No Session or Room exists
//! for these identifiers. Owner checks are repeated for every lookup/close.
use super::app_views::AppViewBinding;
use crate::local::{AppRequestErrorCode, UserAppView};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

/// A view a client renders itself ends when its client stops renewing: a
/// closed or crashed tab never gets to close its view.
pub(crate) const CLIENT_LEASE: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Registry {
    views: BTreeMap<String, (AppViewBinding, UserAppView)>,
    cursors: HashMap<String, u64>,
    /// View id to the instant its client lease lapses.
    leases: HashMap<String, Instant>,
    stopped: bool,
}

impl Registry {
    fn remove_view(&mut self, owner: &str, id: &str) -> Option<AppViewBinding> {
        if self.stopped || self.views.get(id).is_none_or(|(b, _)| b.owner != owner) {
            return None;
        }
        let (binding, _) = self.views.remove(id)?;
        self.leases.remove(id);
        *self.cursors.entry(owner.into()).or_default() += 1;
        Some(binding)
    }
}

#[derive(Clone, Default)]
pub(crate) struct UserAppViews {
    registry: Arc<Mutex<Registry>>,
    changed: Arc<tokio::sync::Notify>,
}

impl UserAppViews {
    pub(crate) fn open(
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

    /// Starts the client lease of a view the client renders itself.
    pub(crate) fn lease(&self, owner: &str, id: &str, now: Instant) -> bool {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        if registry.views.get(id).is_none_or(|(b, _)| b.owner != owner) {
            return false;
        }
        registry.leases.insert(id.into(), now + CLIENT_LEASE);
        true
    }

    /// Extends a leased view for its owner; a view without a lease keeps none.
    pub(crate) fn renew(&self, owner: &str, id: &str, now: Instant) -> bool {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        if registry.views.get(id).is_none_or(|(b, _)| b.owner != owner) {
            return false;
        }
        registry
            .leases
            .get_mut(id)
            .map(|deadline| *deadline = now + CLIENT_LEASE)
            .is_some()
    }

    /// When the view's client lease lapses; `None` once the view is gone or unleased.
    pub(crate) fn lease_deadline(&self, id: &str) -> Option<Instant> {
        let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        registry
            .views
            .contains_key(id)
            .then(|| registry.leases.get(id).copied())?
    }

    pub(crate) fn get(&self, owner: &str, id: &str) -> Option<(AppViewBinding, UserAppView)> {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .views
            .get(id)
            .filter(|(b, _)| b.owner == owner)
            .cloned()
    }

    pub(crate) fn list(&self, owner: &str) -> Vec<UserAppView> {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .views
            .values()
            .filter(|(b, _)| b.owner == owner)
            .map(|(_, v)| v.clone())
            .collect()
    }

    pub(crate) fn has_open_view(&self, owner: &str, installation: &str) -> bool {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .views
            .values()
            .any(|(b, _)| b.owner == owner && b.installation == installation)
    }

    /// Binds a view to another release generation.
    #[cfg(test)]
    pub(crate) fn set_generation(&self, owner: &str, id: &str, generation: u64) -> bool {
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

    pub(crate) fn close(&self, owner: &str, id: &str) -> bool {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let closed = registry.remove_view(owner, id).is_some();
        drop(registry);
        if closed {
            self.changed.notify_waiters();
        }
        closed
    }

    pub(crate) fn record_change(&self, owner: &str) {
        *self
            .registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cursors
            .entry(owner.into())
            .or_default() += 1;
        self.changed.notify_waiters();
    }

    pub(crate) fn shutdown(&self) -> Vec<String> {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        registry.stopped = true;
        let records = std::mem::take(&mut registry.views);
        for (binding, _) in records.values() {
            *registry.cursors.entry(binding.owner.clone()).or_default() += 1;
        }
        registry.leases.clear();
        drop(registry);
        self.changed.notify_waiters();
        records.into_keys().collect()
    }

    pub(crate) fn cursor(&self, owner: &str) -> u64 {
        self.registry
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cursors
            .get(owner)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) async fn wait(&self, owner: &str, after: u64) {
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
        assert!(
            !views.renew("alice", &view.view_id, later),
            "a closed view cannot be renewed"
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
