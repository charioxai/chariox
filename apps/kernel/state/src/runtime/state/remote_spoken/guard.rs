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

struct SpokenWriteOp<T, F> {
    work: F,
    response: std::sync::mpsc::Sender<rusqlite::Result<T>>,
}

impl<T, F> std::fmt::Debug for SpokenWriteOp<T, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SpokenWriteOp")
    }
}

impl<T, F> crate::durable_state::DurableWriterCustomOp for SpokenWriteOp<T, F>
where
    T: Send + 'static,
    F: FnOnce(&mut rusqlite::Connection) -> rusqlite::Result<T> + Send + 'static,
{
    fn execute(
        self: Box<Self>,
        connection: &mut rusqlite::Connection,
        _health: &crate::durable_state::DurableWriterHealth,
    ) -> bool {
        let _ = self.response.send((self.work)(connection));
        false
    }
}

impl KernelRuntimeState {
    fn spoken_db(&self) -> Result<std::sync::MutexGuard<'_, rusqlite::Connection>, DaemonError> {
        self.owned
            .durable_state_store
            .lock_connection("spoken origin")
    }

    pub(super) fn spoken_write<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut rusqlite::Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, DaemonError> {
        let (response, receiver) = std::sync::mpsc::channel();
        self.owned
            .durable_state_store
            .enqueue_custom_write(Box::new(SpokenWriteOp { work, response }))
            .map_err(|_| refusal())?;
        crate::durable_state::await_writer_response(receiver)
            .map_err(|_| refusal())?
            .map_err(|_| refusal())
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

    fn spoken_installed(&self) -> Result<bool, DaemonError> {
        let db = self.spoken_db()?;
        store::installed(&db).map_err(|_| refusal())
    }

    pub(in crate::runtime::state) fn phone_hand_on(
        &self,
        parents: &[&str],
        children: &[&str],
    ) -> Result<(), DaemonError> {
        if parents.is_empty() {
            return Ok(());
        }
        if !self.spoken_installed()? {
            return Ok(());
        }
        let parents: Vec<String> = parents.iter().map(|id| (*id).to_owned()).collect();
        let children: Vec<String> = children.iter().map(|id| (*id).to_owned()).collect();
        self.spoken_write(move |db| {
            if !store::installed(db)? {
                return Ok(());
            }
            let parent_refs: Vec<&str> = parents.iter().map(String::as_str).collect();
            let child_refs: Vec<&str> = children.iter().map(String::as_str).collect();
            store::inherit(db, &parent_refs, &child_refs)
        })
    }

    pub(in crate::runtime::state) fn bind_phone_message(
        &self,
        sender: &str,
        prompt: &str,
        active: Option<&str>,
    ) -> Result<bool, DaemonError> {
        if !self.spoken_installed()? {
            return Ok(true);
        }
        let sender = sender.to_owned();
        let prompt = prompt.to_owned();
        let active = active.map(str::to_owned);
        self.spoken_write(move |db| {
            if !store::installed(db)? {
                return Ok(true);
            }
            store::bind_message(db, &sender, &prompt, active.as_deref())
        })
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
        if !self.spoken_installed()? {
            return Ok(true);
        }
        let mut parents: Vec<String> = inbox_parents(lead).into_iter().map(str::to_owned).collect();
        parents.extend(work.map(str::to_owned));
        let batch_parents: Vec<Vec<String>> = batch
            .iter()
            .map(|row| inbox_parents(row).into_iter().map(str::to_owned).collect())
            .collect();
        let active = active.map(str::to_owned);
        let prompt = prompt.to_owned();
        let keep = self.spoken_write(move |db| {
            if !store::installed(db)? {
                return Ok(Some(batch_parents.len()));
            }
            let parent_refs: Vec<&str> = parents.iter().map(String::as_str).collect();
            let origin = store::origin(db, &parent_refs)?;
            let mut children = vec![prompt.as_str()];
            if let Some(id) = active.as_deref() {
                if let Some(current) = store::guard(db, id)? {
                    if origin.as_ref().is_some_and(|root| root != &current) {
                        return Ok(None);
                    }
                }
                children.push(id);
            }
            let mut keep = 0;
            for ids in &batch_parents {
                let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
                match store::origin(db, &id_refs) {
                    Ok(next) if next == origin => keep += 1,
                    _ => break,
                }
            }
            if origin.is_some() {
                store::inherit(db, &parent_refs, &children)?;
            }
            Ok(Some(keep))
        })?;
        let Some(keep) = keep else {
            return Ok(false);
        };
        batch.truncate(keep);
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
        let input = store::ReserveInput::new(who.clone(), &start, root).unwrap();
        self.spoken_write(move |db| store::reserve_owned(db, &input))
            .unwrap();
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
