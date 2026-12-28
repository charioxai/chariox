// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::durable_state::agent_lifecycle::InboxEvent;

fn inbox_parents(row: &InboxEvent) -> Vec<&str> {
    let mut ids = Vec::new();
    for payload in std::iter::once(&row.payload).chain(row.payload.get("public_answer")) {
        for key in ["sender_prompt_id", "task_id", "work_id"] {
            if let Some(id) = payload.get(key).and_then(serde_json::Value::as_str) {
                ids.push(id);
            }
        }
        if let Some(more) = payload
            .get("task_ids")
            .and_then(serde_json::Value::as_array)
        {
            ids.extend(more.iter().filter_map(serde_json::Value::as_str));
        }
    }
    ids
}

impl KernelRuntimeState {
    fn spoken_db(&self) -> Result<std::sync::MutexGuard<'_, rusqlite::Connection>, DaemonError> {
        self.owned
            .durable_state_store
            .lock_connection("spoken origin")
    }

    pub(in crate::runtime::state) fn phone_guard(
        &self,
        prompt: &str,
    ) -> Result<Option<String>, DaemonError> {
        let db = self.spoken_db()?;
        if !store::installed(&db).map_err(|_| refusal())? {
            return Ok(None);
        }
        store::guard(&db, prompt).map_err(|_| refusal())
    }

    pub(in crate::runtime::state) fn phone_hand_on(
        &self,
        parents: &[&str],
        children: &[&str],
    ) -> Result<(), DaemonError> {
        if parents.is_empty() {
            return Ok(());
        }
        let mut db = self.spoken_db()?;
        if !store::installed(&db).map_err(|_| refusal())? {
            return Ok(());
        }
        store::inherit(&mut db, parents, children).map_err(|_| refusal())
    }

    pub(in crate::runtime::state) fn bind_phone_message(
        &self,
        sender: &str,
        prompt: &str,
        active: Option<&str>,
    ) -> Result<bool, DaemonError> {
        let mut db = self.spoken_db()?;
        if !store::installed(&db).map_err(|_| refusal())? {
            return Ok(true);
        }
        store::bind_message(&mut db, sender, prompt, active).map_err(|_| refusal())
    }

    /// Deliver only a contiguous batch from one phone turn. An incompatible
    /// urgent message must wait for the active turn to finish instead of steering it.
    pub(in crate::runtime::state) fn bind_phone_inbox(
        &self,
        lead: &InboxEvent,
        batch: &mut Vec<InboxEvent>,
        work: Option<&str>,
        active: Option<&str>,
        prompt: &str,
    ) -> Result<bool, DaemonError> {
        let mut db = self.spoken_db()?;
        if !store::installed(&db).map_err(|_| refusal())? {
            return Ok(true);
        }
        let mut parents = inbox_parents(lead);
        parents.extend(work);
        let origin = store::origin(&db, &parents).map_err(|_| refusal())?;
        let mut children = vec![prompt];
        if let Some(id) = active {
            if let Some(current) = store::guard(&db, id).map_err(|_| refusal())? {
                if origin.as_ref().is_some_and(|root| root != &current) {
                    return Ok(false);
                }
            }
            children.push(id);
        }
        let mut keep = 0;
        for row in batch.iter() {
            let ids = inbox_parents(row);
            match store::origin(&db, &ids) {
                Ok(next) if next == origin => keep += 1,
                _ => break,
            }
        }
        batch.truncate(keep);
        if origin.is_some() {
            store::inherit(&mut db, &parents, &children).map_err(|_| refusal())?;
        }
        Ok(true)
    }

    pub(in crate::runtime::state) fn active_spoken_prompt(
        &self,
        room: &str,
        agent: &str,
    ) -> Option<String> {
        self.owned
            .prompt_state_owner
            .turn_prompts_snapshot(room, agent)
            .0
            .map(|p| p.id().to_owned())
    }

    pub(in crate::runtime::state) fn remote_phone_guarded(&self, room: &str, agent: &str) -> bool {
        self.active_spoken_prompt(room, agent)
            .is_some_and(|id| !matches!(self.phone_guard(&id), Ok(None)))
    }

    pub(in crate::runtime::state) fn live_phone_origin(&self, root: &str) -> bool {
        self.remote_spoken
            .session(root)
            .is_some_and(|live| live.who.owner == self.kernel_owner_user_id())
    }

    pub(in crate::runtime::state) async fn ask_phone(
        &self,
        root: &str,
        room: &str,
        agent: &str,
        turn: &str,
    ) -> Result<(), DaemonError> {
        let live = self.remote_spoken.session(root).ok_or_else(refusal)?;
        if live.who.owner != self.kernel_owner_user_id() {
            return Err(refusal());
        }
        let mut ask = std::pin::pin!(live.ask(turn));
        loop {
            tokio::select! {
                opened = &mut ask => {
                    if opened && self.active_spoken_prompt(room, agent).as_deref() == Some(turn)
                        && live.open() && live.who.owner == self.kernel_owner_user_id() {
                        return Ok(());
                    }
                    return Err(refusal());
                }
                () = tokio::time::sleep(Duration::from_millis(250)) => {
                    if !live.open() || self.active_spoken_prompt(room, agent).as_deref() != Some(turn) {
                        return Err(refusal());
                    }
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn remote_start_for_test(&self, room: &str, agent: &str, pin: bool) -> String {
        let who = Binding::new(&self.kernel_owner_user_id(), "phone", "desk");
        let start = Start {
            request_id: "queued-speech".into(),
            room: room.into(),
            agent: agent.into(),
            words: "Read this aloud".into(),
            locked: true,
            requires_phone_pin: pin,
        };
        let (_connection, _rx) = self.remote_spoken.connect();
        let link = self.remote_spoken.channel().unwrap();
        let Outcome::Started { root } = self
            .spoken_operation(&link, who, Operation::Start(start))
            .await
        else {
            panic!("the busy agent did not accept the spoken prompt");
        };
        assert_eq!(
            self.phone_guard(&root).unwrap().as_deref(),
            pin.then_some(root.as_str())
        );
        root
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn remote_batch_for_test(&self, lead: &InboxEvent, batch: &mut Vec<InboxEvent>) {
        assert!(self
            .bind_phone_inbox(lead, batch, None, None, "batched")
            .unwrap());
        assert_eq!(
            self.phone_guard("batched").unwrap().as_deref(),
            Some("parent-turn")
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn remote_turn_for_test(&self, root: &str, pin: bool) {
        let who = Binding::new(&self.kernel_owner_user_id(), "phone", "desk");
        let start = Start {
            request_id: root.into(),
            room: "room".into(),
            agent: "agent".into(),
            words: "words".into(),
            locked: true,
            requires_phone_pin: pin,
        };
        store::reserve(&mut self.spoken_db().unwrap(), &who, &start, root).unwrap();
        self.remote_spoken
            .state
            .lock()
            .unwrap()
            .sessions
            .insert(root.into(), Arc::new(Live::new(who)));
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn phone_question_for_test(&self, root: &str) -> Option<String> {
        self.remote_spoken.session(root)?.question().map(|q| q.id)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn phone_finish_for_test(&self, root: &str, id: &str, opened: bool) -> bool {
        self.remote_spoken.session(root).is_some_and(|live| {
            live.question()
                .is_some_and(|q| q.id == id && live.finish(&q, opened))
        })
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn stop_remote_for_test(&self, root: &str) {
        self.remote_spoken.stop(root);
    }
}
