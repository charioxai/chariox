//! The agents this kernel runs for other kernels, and their count for readers that must not
//! take the app lock.
use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use crate::execution_lease::LeasedAgent;

/// How many agents this kernel runs for other kernels right now.
#[derive(Debug, Clone, Default)]
pub(crate) struct LeasedAgentCount(Arc<AtomicU32>);

impl LeasedAgentCount {
    pub(crate) fn get(&self) -> u32 {
        self.0.load(Ordering::Acquire)
    }
}

/// Leased agents by id. Agents join and leave only through this type, so the published count
/// cannot drift from the table.
#[derive(Debug, Default)]
pub(super) struct LeasedAgentTable {
    agents: BTreeMap<String, LeasedAgent>,
    count: LeasedAgentCount,
}

impl LeasedAgentTable {
    pub(super) fn count(&self) -> LeasedAgentCount {
        self.count.clone()
    }

    pub(super) fn insert(&mut self, id: String, agent: LeasedAgent) -> Option<LeasedAgent> {
        let replaced = self.agents.insert(id, agent);
        self.publish_count();
        replaced
    }

    pub(super) fn remove(&mut self, id: &str) -> Option<LeasedAgent> {
        let removed = self.agents.remove(id);
        self.publish_count();
        removed
    }

    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        self.agents.clear();
        self.publish_count();
    }

    pub(super) fn get_mut(&mut self, id: &str) -> Option<&mut LeasedAgent> {
        self.agents.get_mut(id)
    }

    fn publish_count(&self) {
        self.count
            .0
            .store(self.agents.len() as u32, Ordering::Release);
    }
}

impl Deref for LeasedAgentTable {
    type Target = BTreeMap<String, LeasedAgent>;

    fn deref(&self) -> &Self::Target {
        &self.agents
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_published_count_follows_every_change_of_the_table() {
        let mut table = LeasedAgentTable::default();
        let count = table.count();
        let agent = |id: &str| {
            LeasedAgent::new(
                id.into(),
                "lease".into(),
                "home-agent".into(),
                "dev-stub".into(),
                "default".into(),
                None,
                None,
                None,
                None,
                "session".into(),
                "agent".into(),
                "attachment".into(),
            )
        };
        table.insert("first".into(), agent("first"));
        table.insert("second".into(), agent("second"));
        table.insert("second".into(), agent("second"));
        assert_eq!(count.get(), 2);
        table.remove("first");
        table.remove("absent");
        assert_eq!(count.get(), 1);
        table.clear();
        assert_eq!(count.get(), 0);
    }
}
