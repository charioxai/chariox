//! MP-08/MP-11: shared opener attribution, active agent tab use, and agent activity.
use crate::session::{EnvironmentActor, EnvironmentActorKind};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

/// Row 952: how long an agent's active-use hold on a tab lasts without another mutation
/// when no turn-end release arrived first. Released immediately once the agent's turn ends.
pub(crate) const AGENT_TAB_ACTIVE_LEASE: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
struct ActiveAgentTabUse {
    actor: EnvironmentActor,
    until: Instant,
    in_flight: usize,
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TabOwnerFilter {
    All,
    Person,
    Room(String),
}

impl TabOwnerFilter {
    pub(crate) fn from_param(value: &Value) -> Self {
        if value.as_str() == Some("person") {
            return Self::Person;
        }
        if let Some(room) = value.get("room").and_then(Value::as_str) {
            if !room.is_empty() {
                return Self::Room(room.to_owned());
            }
        }
        Self::All
    }

    pub(crate) fn to_param(&self) -> Option<Value> {
        match self {
            Self::All => None,
            Self::Person => Some(json!("person")),
            Self::Room(room) => Some(json!({"room": room})),
        }
    }

    fn matches(&self, owner_room_id: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Person => owner_room_id.is_none(),
            Self::Room(room) => owner_room_id == Some(room.as_str()),
        }
    }
}

pub(crate) fn filter_tabs(state: &mut Value, filter: &TabOwnerFilter) {
    if matches!(filter, TabOwnerFilter::All) {
        return;
    }
    let mut kept = BTreeSet::new();
    if let Some(tabs) = state.get_mut("tabs").and_then(Value::as_array_mut) {
        tabs.retain(|tab| {
            let owner = tab.get("owner_room_id").and_then(Value::as_str);
            let keep = filter.matches(owner);
            if keep {
                if let Some(id) = tab["tab_id"].as_str() {
                    kept.insert(id.to_owned());
                }
            }
            keep
        });
    }
    if let Some(active) = state.get("active_tab_id").and_then(Value::as_str) {
        if !kept.contains(active) {
            state["active_tab_id"] = Value::Null;
        }
    }
}

#[derive(Default)]
pub(super) struct BrowserTabActivity {
    openers: BTreeMap<String, EnvironmentActor>,
    /// Row 871: Room that owns each Room Tab (`None` = person Tab). Persisted alongside `openers`.
    owner_rooms: BTreeMap<String, String>,
    /// Row 952: tabs an agent is actively mutating or working in right now.
    active_users: BTreeMap<String, ActiveAgentTabUse>,
    /// Row 952: tabs held by an open browser-region or hand-off card for a specific agent.
    card_holders: BTreeMap<String, EnvironmentActor>,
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
    /// Reads the openers and room owners a previous model saved at `path` and keeps saving there.
    pub(super) fn persist_at(&mut self, path: std::path::PathBuf) {
        if let Some(saved) = std::fs::read(&path).ok().and_then(|bytes| {
            serde_json::from_slice::<BTreeMap<String, EnvironmentActor>>(&bytes).ok()
        }) {
            for (tab, actor) in saved {
                self.openers.entry(tab).or_insert(actor);
            }
        }
        let rooms_path = path.with_file_name("tab-owner-rooms.json");
        if let Some(saved) = std::fs::read(&rooms_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, String>>(&bytes).ok())
        {
            for (tab, room) in saved {
                self.owner_rooms.entry(tab).or_insert(room);
            }
        }
        self.persist = Some(path);
    }
    /// A failed save leaves the attribution in memory only, as before: the next change saves again.
    fn save(&self) {
        let Some(path) = &self.persist else { return };
        Self::write_json_atomic(path, &self.openers, "the browser Tab openers");
        Self::write_json_atomic(
            &path.with_file_name("tab-owner-rooms.json"),
            &self.owner_rooms,
            "the browser Tab Room owners",
        );
    }
    fn write_json_atomic<T: serde::Serialize>(path: &std::path::Path, value: &T, label: &str) {
        let Ok(bytes) = serde_json::to_vec(value) else {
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
            tracing::warn!(error = %error, "{label} were not saved");
        }
    }
    // MP-08/MP-10: restored stable Tabs keep their opener attribution. Actions, active holds
    // and activity belong to the dead browser and cannot attribute new popups.
    pub(super) fn browser_restarted(&mut self) {
        self.actions.clear();
        self.active_users.clear();
        self.activity = None;
    }
    pub(super) fn retain(&mut self, tabs: &Value) {
        if let Some(tabs) = tabs.as_array() {
            let live = |id: &str| tabs.iter().any(|tab| tab["tab_id"] == id);
            // A browser that is still starting reports no Tabs: that is not every Tab closing.
            if !tabs.is_empty() {
                let known = self.openers.len();
                let known_rooms = self.owner_rooms.len();
                self.openers.retain(|id, _| live(id));
                self.owner_rooms.retain(|id, _| live(id));
                self.active_users.retain(|id, _| live(id));
                self.card_holders.retain(|id, _| live(id));
                self.last_tab.retain(|_, id| live(id));
                if self.openers.len() != known || self.owner_rooms.len() != known_rooms {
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
    pub(super) fn creation_source_room(&self, action: &str) -> Option<String> {
        let (source, _, _) = self.actions.get(action)?;
        self.owner_rooms.get(source).cloned()
    }
    pub(super) fn owner_room(&self, tab: &str) -> Option<String> {
        self.owner_rooms.get(tab).cloned()
    }
    pub(super) fn inherit_owner_room(&mut self, tab: &str, opener_tab: &str) {
        if self.owner_rooms.contains_key(tab) {
            return;
        }
        if let Some(room) = self.owner_rooms.get(opener_tab).cloned() {
            self.owner_rooms.insert(tab.into(), room);
            self.save();
        }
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
    pub(super) fn opened_in_room(
        &mut self,
        actor: EnvironmentActor,
        tab: &str,
        owner_room: Option<&str>,
    ) {
        let mut changed = self.openers.insert(tab.into(), actor.clone()).as_ref() != Some(&actor);
        match owner_room.filter(|room| !room.is_empty()) {
            Some(room) => {
                if self.owner_rooms.insert(tab.into(), room.into()).as_deref() != Some(room) {
                    changed = true;
                }
            }
            None => {
                if self.owner_rooms.remove(tab).is_some() {
                    changed = true;
                }
            }
        }
        if changed {
            self.save();
        }
        self.touch_agent_use(&actor, tab, Instant::now());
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
    pub(super) fn prune_expired(&mut self, now: Instant) {
        self.active_users
            .retain(|_, use_state| use_state.in_flight > 0 || use_state.until > now);
    }
    /// Row 952: returns the other agent currently actively using `tab`, if any.
    pub(super) fn active_agent_conflict(
        &mut self,
        actor_id: &str,
        tab: &str,
        now: Instant,
    ) -> Option<&EnvironmentActor> {
        self.prune_expired(now);
        if let Some(holder) = self.card_holders.get(tab) {
            if holder.kind == EnvironmentActorKind::Agent && holder.actor_id != actor_id {
                return Some(holder);
            }
        }
        if let Some(active) = self.active_users.get(tab) {
            if active.actor.actor_id != actor_id && (active.in_flight > 0 || active.until > now) {
                return Some(&active.actor);
            }
        }
        None
    }
    pub(super) fn begin_agent_use(&mut self, actor: &EnvironmentActor, tab: &str, now: Instant) {
        if actor.kind != EnvironmentActorKind::Agent {
            return;
        }
        let until = now + AGENT_TAB_ACTIVE_LEASE;
        match self.active_users.get_mut(tab) {
            Some(entry) if entry.actor.actor_id == actor.actor_id => {
                entry.actor = actor.clone();
                entry.in_flight = entry.in_flight.saturating_add(1);
                entry.until = until;
            }
            _ => {
                self.active_users.insert(
                    tab.into(),
                    ActiveAgentTabUse {
                        actor: actor.clone(),
                        until,
                        in_flight: 1,
                    },
                );
            }
        }
    }
    pub(super) fn end_agent_use(&mut self, actor_id: &str, tab: &str, now: Instant) {
        if let Some(entry) = self.active_users.get_mut(tab) {
            if entry.actor.actor_id == actor_id {
                entry.in_flight = entry.in_flight.saturating_sub(1);
                entry.until = now + AGENT_TAB_ACTIVE_LEASE;
            }
        }
    }
    pub(super) fn touch_agent_use(&mut self, actor: &EnvironmentActor, tab: &str, now: Instant) {
        if actor.kind != EnvironmentActorKind::Agent {
            return;
        }
        let until = now + AGENT_TAB_ACTIVE_LEASE;
        match self.active_users.get_mut(tab) {
            Some(entry) if entry.actor.actor_id == actor.actor_id => {
                entry.actor = actor.clone();
                entry.until = until;
            }
            _ => {
                self.active_users.insert(
                    tab.into(),
                    ActiveAgentTabUse {
                        actor: actor.clone(),
                        until,
                        in_flight: 0,
                    },
                );
            }
        }
    }
    pub(super) fn clear_tab_active_use(&mut self, tab: &str) {
        self.active_users.remove(tab);
    }
    #[cfg(test)]
    pub(super) fn release_agent(&mut self, actor_id: &str) {
        self.active_users
            .retain(|_, entry| entry.actor.actor_id != actor_id || entry.in_flight > 0);
    }
    pub(super) fn disconnect_agent(&mut self, actor_id: &str) {
        self.active_users
            .retain(|_, entry| entry.actor.actor_id != actor_id);
        self.card_holders
            .retain(|_, actor| actor.actor_id != actor_id);
    }
    pub(super) fn idle_candidate_agent_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .active_users
            .values()
            .filter(|entry| entry.in_flight == 0)
            .filter_map(|entry| {
                entry
                    .actor
                    .actor_id
                    .strip_prefix("agent:")
                    .map(str::to_owned)
            })
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }
    pub(super) fn release_idle_agent_ids(&mut self, idle_agent_ids: &BTreeSet<String>) {
        self.active_users.retain(|_, entry| {
            entry.in_flight > 0
                || entry
                    .actor
                    .actor_id
                    .strip_prefix("agent:")
                    .is_none_or(|id| !idle_agent_ids.contains(id))
        });
    }
    #[cfg(test)]
    pub(super) fn release_idle_agents(&mut self, is_active: impl Fn(&str) -> bool) {
        let idle: BTreeSet<String> = self
            .idle_candidate_agent_ids()
            .into_iter()
            .filter(|id| !is_active(id))
            .collect();
        self.release_idle_agent_ids(&idle);
    }
    pub(super) fn set_card_holders(&mut self, holders: BTreeMap<String, EnvironmentActor>) {
        self.card_holders = holders;
    }
    #[cfg(test)]
    pub(super) fn elapse_active_uses(&mut self) {
        let past = Instant::now() - AGENT_TAB_ACTIVE_LEASE - Duration::from_secs(1);
        for entry in self.active_users.values_mut() {
            entry.until = past;
        }
    }
    fn active_agent_for(&self, tab: &str, now: Instant) -> Option<&EnvironmentActor> {
        if let Some(active) = self.active_users.get(tab) {
            if active.in_flight > 0 || active.until > now {
                return Some(&active.actor);
            }
        }
        self.card_holders
            .get(tab)
            .filter(|actor| actor.kind == EnvironmentActorKind::Agent)
    }
    /// Row 755: a live tab opened by `actor_id` that satisfies `usable` and is not reserved by an
    /// owner hand-off: prefers the agent's most recently used owned tab, falling back to any other
    /// owned tab (e.g. after closing the latest). Row 952: a tab another agent is actively using
    /// (in flight or within its turn lease) or an open browser card holds (a `view.browser_region`
    /// or hand-off card, the agent's own included) is not reused: a plain open would be refused
    /// `agent_tab_busy` there, or navigate the card's page away from the person.
    pub(super) fn reusable_tab(
        &self,
        actor_id: &str,
        usable: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let now = Instant::now();
        let peer_active = |tab: &str| {
            self.active_users.get(tab).is_some_and(|active| {
                active.actor.actor_id != actor_id && (active.in_flight > 0 || active.until > now)
            })
        };
        let can_reuse = |tab: &str| {
            !self.attention.contains(tab)
                && !self.handoff_reserved.blocks(tab)
                && !self.card_holders.contains_key(tab)
                && !peer_active(tab)
                && usable(tab)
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
    /// MP-08/MP-11: the native tab strip groups agent Tabs under the active or opening agent's name.
    pub(super) fn agent_groups(&self, now: Instant) -> Value {
        let mut grouped: BTreeMap<&str, &EnvironmentActor> = BTreeMap::new();
        for (tab, actor) in &self.openers {
            if actor.kind == EnvironmentActorKind::Agent {
                grouped.insert(tab.as_str(), actor);
            }
        }
        for (tab, actor) in &self.card_holders {
            if actor.kind == EnvironmentActorKind::Agent {
                grouped.insert(tab.as_str(), actor);
            }
        }
        for (tab, active) in &self.active_users {
            if active.in_flight > 0 || active.until > now {
                grouped.insert(tab.as_str(), &active.actor);
            }
        }
        Value::Array(
            grouped
                .into_iter()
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
    pub(super) fn project(&self, state: &mut Value, now: Instant) {
        if let Some(tabs) = state.get_mut("tabs").and_then(Value::as_array_mut) {
            for tab in tabs {
                let (opener, active, owner_room) = match tab["tab_id"].as_str() {
                    Some(id) => (
                        self.openers.get(id).map(actor_view),
                        self.active_agent_for(id, now).map(actor_view),
                        self.owner_rooms.get(id).cloned(),
                    ),
                    None => (None, None, None),
                };
                tab["opened_by"] = opener.unwrap_or(Value::Null);
                tab["owner_room_id"] = owner_room.map(Value::String).unwrap_or(Value::Null);
                if let Some(active) = active {
                    tab["active_agent"] = active;
                } else if let Some(object) = tab.as_object_mut() {
                    object.remove("active_agent");
                }
            }
            state["agent_activity"] = self.activity();
        }
    }
}

fn actor_view(actor: &EnvironmentActor) -> Value {
    json!({"actor_id":actor.actor_id,"kind":actor.kind,"display_label":actor.display_label})
}
