//! MP-08/MP-11: shared opener attribution and agent activity, without input authority.
use crate::session::{EnvironmentActor, EnvironmentActorKind};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// MP-11 A07: tabs reserved by pending or in-flight claimed owner hand-offs.
/// `All` is fail-closed when reservation state cannot be verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HandoffTabReservation {
    Tabs(BTreeSet<String>),
    All,
}
impl Default for HandoffTabReservation {
    fn default() -> Self {
        Self::Tabs(BTreeSet::new())
    }
}
impl HandoffTabReservation {
    pub(crate) fn blocks(&self, tab: &str) -> bool {
        match self {
            Self::Tabs(tabs) => tabs.contains(tab),
            Self::All => true,
        }
    }
}

#[derive(Default)]
pub(super) struct BrowserTabActivity {
    openers: BTreeMap<String, EnvironmentActor>,
    /// Row 755: each agent's most recently opened or acted-on owned tab, for tab reuse.
    last_tab: BTreeMap<String, String>,
    // MP-08: only controller evidence naming an admitted action can attribute
    // a creation. A persistent opener/document alone says nothing about actor.
    actions: BTreeMap<String, (String, String, EnvironmentActor)>,
    sequence: u64,
    activity: Option<Value>,
    /// Tabs a person is asked to act in (an open hand-off card): their agent's native group says so.
    attention: BTreeSet<String>,
    /// MP-11 A07: tabs reserved by pending or in-flight claimed owner hand-offs.
    handoff_reserved: HandoffTabReservation,
    /// Row 548: where `openers` are kept, so a rebuilt model (hot reload, restart) still knows whose Tab is whose.
    persist: Option<std::path::PathBuf>,
}
impl BrowserTabActivity {
    /// Reads the openers a previous model saved at `path` and keeps saving there.
    pub(super) fn persist_at(&mut self, path: std::path::PathBuf) {
        if let Some(saved) = std::fs::read(&path).ok().and_then(|bytes| {
            serde_json::from_slice::<BTreeMap<String, EnvironmentActor>>(&bytes).ok()
        }) {
            for (tab, actor) in saved {
                self.openers.entry(tab).or_insert(actor);
            }
        }
        self.persist = Some(path);
    }
    /// A failed save leaves the attribution in memory only, as before: the next change saves again.
    fn save(&self) {
        let Some(path) = &self.persist else { return };
        let Ok(bytes) = serde_json::to_vec(&self.openers) else {
            return;
        };
        let temporary = path.with_extension("tmp");
        let written = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(&temporary)?.write_all(&bytes)?;
            std::fs::rename(&temporary, path)
        })();
        if let Err(error) = written {
            tracing::warn!(error = %error, "the browser Tab openers were not saved");
        }
    }
    // MP-08/MP-10: restored stable Tabs keep their opener attribution. Actions
    // and activity belong to the dead browser and cannot attribute new popups.
    pub(super) fn browser_restarted(&mut self) {
        self.actions.clear();
        self.activity = None;
    }
    pub(super) fn retain(&mut self, tabs: &Value) {
        if let Some(tabs) = tabs.as_array() {
            let live = |id: &str| tabs.iter().any(|tab| tab["tab_id"] == id);
            // A browser that is still starting reports no Tabs: that is not every Tab closing.
            if !tabs.is_empty() {
                let known = self.openers.len();
                self.openers.retain(|id, _| live(id));
                self.last_tab.retain(|_, id| live(id));
                if self.openers.len() != known {
                    self.save();
                }
            }
            // MP-08/MP-11: captured creations survive their source navigation.
            // finish() bounds these associations by the compacted action ledger;
            // cancellation, takeover and process restart still discard them.
            if self
                .activity
                .as_ref()
                .and_then(|a| a["tab_id"].as_str())
                .is_some_and(|id| !live(id))
            {
                self.activity = None;
            }
        }
    }
    pub(super) fn remember_action(
        &mut self,
        action: &str,
        actor: &EnvironmentActor,
        source: &str,
        document: &str,
    ) {
        self.actions.insert(
            action.into(),
            (source.into(), document.into(), actor.clone()),
        );
    }
    pub(super) fn creation_actor(&self, action: &str) -> Option<&EnvironmentActor> {
        self.actions.get(action).map(|(_, _, actor)| actor)
    }
    pub(super) fn forget_source(&mut self, source: &str) {
        self.actions.retain(|_, (tab, _, _)| tab != source);
    }
    pub(super) fn forget_action(&mut self, action: &str) {
        self.actions.remove(action);
    }
    pub(super) fn retain_actions(&mut self, live: impl Fn(&str) -> bool) {
        self.actions.retain(|id, _| live(id));
    }
    pub(super) fn opened(&mut self, actor: EnvironmentActor, tab: &str) {
        if self.openers.insert(tab.into(), actor.clone()).as_ref() != Some(&actor) {
            self.save();
        }
        if actor.kind == EnvironmentActorKind::Agent {
            self.last_tab.insert(actor.actor_id.clone(), tab.into());
        }
        self.acted(&actor, tab);
    }
    pub(super) fn acted(&mut self, actor: &EnvironmentActor, tab: &str) {
        if actor.kind == EnvironmentActorKind::Agent {
            if self
                .openers
                .get(tab)
                .is_some_and(|opener| opener.actor_id == actor.actor_id)
            {
                self.last_tab.insert(actor.actor_id.clone(), tab.into());
            }
            self.sequence = self.sequence.saturating_add(1);
            self.activity =
                Some(json!({"sequence":self.sequence,"tab_id":tab,"actor":actor_view(actor)}));
        }
    }
    /// Row 755: a live tab opened by `actor_id` that satisfies `usable` and is not reserved by an
    /// owner hand-off: prefers the agent's most recently used owned tab, falling back to any other
    /// owned tab (e.g. after closing the latest).
    pub(super) fn reusable_tab(
        &self,
        actor_id: &str,
        usable: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let can_reuse = |tab: &str| {
            !self.attention.contains(tab) && !self.handoff_reserved.blocks(tab) && usable(tab)
        };
        if let Some(tab) = self.last_tab.get(actor_id) {
            if self
                .openers
                .get(tab)
                .is_some_and(|opener| opener.actor_id == actor_id)
                && can_reuse(tab)
            {
                return Some(tab.clone());
            }
        }
        self.openers.iter().find_map(|(tab, opener)| {
            (opener.actor_id == actor_id && can_reuse(tab)).then(|| tab.clone())
        })
    }
    /// MP-08/MP-11: the native tab strip groups agent Tabs under the agent's name.
    pub(super) fn agent_groups(&self) -> Value {
        Value::Array(
            self.openers
                .iter()
                .filter(|(_, actor)| actor.kind == EnvironmentActorKind::Agent)
                .map(|(tab, actor)| {
                    json!({"tab_id":tab,"label":actor.display_label,"needs_person":self.attention.contains(tab)})
                })
                .collect(),
        )
    }
    pub(super) fn set_attention(&mut self, tabs: BTreeSet<String>) {
        self.attention = tabs;
    }
    pub(super) fn set_handoff_reserved(&mut self, reserved: HandoffTabReservation) {
        self.handoff_reserved = reserved;
    }
    pub(super) fn activity(&self) -> Value {
        self.activity.clone().unwrap_or(Value::Null)
    }
    pub(super) fn project(&self, state: &mut Value) {
        if let Some(tabs) = state.get_mut("tabs").and_then(Value::as_array_mut) {
            for tab in tabs {
                let opener = tab["tab_id"].as_str().and_then(|id| self.openers.get(id));
                tab["opened_by"] = opener.map(actor_view).unwrap_or(Value::Null);
            }
            state["agent_activity"] = self.activity();
        }
    }
}

fn actor_view(actor: &EnvironmentActor) -> Value {
    json!({"actor_id":actor.actor_id,"kind":actor.kind,"display_label":actor.display_label})
}
