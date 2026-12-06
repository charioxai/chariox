//! Tracks provider MCP requests until their HTTP handlers finish. Provider turn
//! notifications can precede the completion of those handlers, so prompt
//! settlement must not mistake a still-running tool for an idle agent.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::ProviderOutputDeadlineStore;

#[derive(Clone)]
struct ActiveRuntimeToolCall {
    token: u64,
    tool_name: String,
    started_at_ms: u64,
}

#[derive(Clone, Default)]
pub(crate) struct RuntimeToolCallActivity {
    calls: Arc<Mutex<BTreeMap<String, Vec<ActiveRuntimeToolCall>>>>,
    next_token: Arc<AtomicU64>,
}

pub(crate) struct RuntimeToolCallGuard {
    activity: RuntimeToolCallActivity,
    token: u64,
    provider_run_ids: Vec<String>,
    output_deadlines: ProviderOutputDeadlineStore,
}

impl RuntimeToolCallActivity {
    #[cfg(test)]
    pub(super) fn begin(
        &self,
        provider_run_ids: impl IntoIterator<Item = String>,
        output_deadlines: ProviderOutputDeadlineStore,
    ) -> RuntimeToolCallGuard {
        self.begin_named("chariox", provider_run_ids, output_deadlines)
    }

    pub(super) fn begin_named(
        &self,
        tool_name: &str,
        provider_run_ids: impl IntoIterator<Item = String>,
        output_deadlines: ProviderOutputDeadlineStore,
    ) -> RuntimeToolCallGuard {
        let provider_run_ids = provider_run_ids.into_iter().collect::<Vec<_>>();
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let started_at_ms = crate::session::unix_epoch_ms();
        let name = if tool_name.trim().is_empty() {
            "chariox".to_owned()
        } else {
            tool_name.trim().to_owned()
        };
        let mut calls = self.calls.lock().expect("runtime tool activity poisoned");
        for provider_run_id in &provider_run_ids {
            calls
                .entry(provider_run_id.clone())
                .or_default()
                .push(ActiveRuntimeToolCall {
                    token,
                    tool_name: name.clone(),
                    started_at_ms,
                });
        }
        RuntimeToolCallGuard {
            activity: self.clone(),
            token,
            provider_run_ids,
            output_deadlines,
        }
    }

    #[cfg(test)]
    pub(crate) fn hold_for_test(&self, provider_run_id: &str) -> RuntimeToolCallGuard {
        self.begin(
            [provider_run_id.to_string()],
            ProviderOutputDeadlineStore::default(),
        )
    }

    pub(crate) fn active_count(&self, provider_run_id: &str) -> usize {
        self.calls
            .lock()
            .expect("runtime tool activity poisoned")
            .get(provider_run_id)
            .map_or(0, Vec::len)
    }

    /// Oldest in-flight Chariox runtime MCP tool call on `provider_run_id`.
    pub(crate) fn running_tool(&self, provider_run_id: &str) -> Option<(String, u64)> {
        self.calls
            .lock()
            .expect("runtime tool activity poisoned")
            .get(provider_run_id)?
            .iter()
            .min_by_key(|call| (call.started_at_ms, call.token))
            .map(|call| (call.tool_name.clone(), call.started_at_ms))
    }
}

impl Drop for RuntimeToolCallGuard {
    fn drop(&mut self) {
        let mut calls = self
            .activity
            .calls
            .lock()
            .expect("runtime tool activity poisoned");
        for provider_run_id in &self.provider_run_ids {
            let Some(entries) = calls.get_mut(provider_run_id) else {
                continue;
            };
            entries.retain(|call| call.token != self.token);
            if entries.is_empty() {
                calls.remove(provider_run_id);
                self.output_deadlines
                    .schedule(provider_run_id, crate::session::unix_epoch_ms());
            }
        }
    }
}
