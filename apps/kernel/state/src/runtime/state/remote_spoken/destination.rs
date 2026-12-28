// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::super::press_to_talk::{
    Reply, TalkAgent, SHOWN_CHARS, SPOKEN_ANSWER_BRIEF, SPOKEN_WHILE_LOCKED,
};
use super::*;

impl KernelRuntimeState {
    pub(super) async fn spoken_operation(
        &self,
        link: &mpsc::Sender<SpokenEvent>,
        who: Binding,
        op: Operation,
    ) -> Outcome {
        let session = |id: &str| {
            self.remote_spoken
                .session(id)
                .filter(|live| live.who == who)
        };
        match op {
            Operation::Probe => Outcome::Ready,
            Operation::Start(start) => self.start_remote_spoken(link, who, &start).await,
            Operation::Read { root, after, stop } => {
                let Some(live) = session(&root) else {
                    return Outcome::Refused;
                };
                if stop {
                    self.remote_spoken.stop(&root);
                    return Outcome::Finished;
                }
                live.read(after)
                    .await
                    .map_or(Outcome::Refused, Outcome::Page)
            }
            Operation::Finish {
                root,
                question,
                opened,
            } => {
                if session(&root).is_some_and(|live| live.finish(&question, opened)) {
                    Outcome::Finished
                } else {
                    Outcome::Refused
                }
            }
        }
    }

    fn already_admitted(&self, start: &Start, root: &str) -> bool {
        let Ok(session) = self.owned.session_store.get_session(&start.room) else {
            return false;
        };
        let prompts = &self.owned.prompt_state_owner;
        prompts
            .with_queued_prompt(&session, &start.agent, root, || Ok(()))
            .ok()
            .flatten()
            .is_some()
            || prompts
                .active_prompt_for_agent_snapshot(&session, &start.agent)
                .is_some_and(|p| p.id() == root)
            || self
                .owned
                .operational_history_store
                .load_prompt_settlement_event(&start.room, &start.agent, root)
                .ok()
                .flatten()
                .is_some()
    }

    async fn start_remote_spoken(
        &self,
        link: &mpsc::Sender<SpokenEvent>,
        who: Binding,
        start: &Start,
    ) -> Outcome {
        if start.words.trim().is_empty()
            || start.words.len() > 65536
            || start.room.trim().is_empty()
            || start.request_id.is_empty()
            || start.request_id.len() > 128
            || (start.requires_phone_pin && !start.locked)
        {
            return Outcome::Refused;
        }
        let Ok((room, attachment, id)) =
            self.resolve_app_prompt_target(&who.owner, &start.agent, Some(&start.room))
        else {
            return Outcome::Refused;
        };
        if room != start.room {
            return Outcome::Refused;
        }
        let receipt = {
            let Ok(mut db) = self
                .owned
                .durable_state_store
                .lock_connection("reserve spoken prompt")
            else {
                return Outcome::Refused;
            };
            let Ok(receipt) = store::reserve(&mut db, &who, start, &id) else {
                return Outcome::Refused;
            };
            receipt
        };
        let root = receipt.root;
        if !receipt.fresh {
            // The previous owner of this reservation might still be dispatching. Only it can submit.
            return if receipt.accepted || self.already_admitted(start, &root) {
                Outcome::Started { root }
            } else {
                Outcome::Uncertain
            };
        }

        let live = Arc::new(Live::new(who));
        {
            let Ok(mut state) = self.remote_spoken.state.lock() else {
                return Outcome::Refused;
            };
            if state.sessions.len() >= 32
                || !state.link.as_ref().is_some_and(|tx| tx.same_channel(link))
            {
                return Outcome::Refused;
            }
            state.sessions.insert(root.clone(), live.clone());
        }
        let mut reply = self.follow_reply(&TalkAgent {
            session_id: room.clone(),
            agent_id: start.agent.clone(),
            name: String::new(),
        });
        reply.prompt_id = root.clone();
        reply.only_bound = true;
        let mut guard = Admission {
            service: &self.remote_spoken,
            root: Some(&root),
        };
        // The phone owns the PIN question. The destination's own screen stays untouched.
        let prompt = crate::session::PromptQueueItem::new(
            &root,
            attachment,
            &start.agent,
            &start.words,
            crate::session::PromptStatus::Queued,
        )
        // Keep the guarded root even when this queues with Room tools disabled.
        .with_durable_operation(&root, format!("spoken:{}", start.request_id))
        .with_hidden_system_context(if start.requires_phone_pin {
            SPOKEN_WHILE_LOCKED
        } else {
            SPOKEN_ANSWER_BRIEF
        });
        if !live.open() || self.kernel_owner_user_id() != live.who.owner {
            self.remote_spoken.stop(&root);
            return Outcome::Refused;
        }
        if !matches!(self.submit_app_agent_prompt(room, prompt).await, Ok(actual) if actual == root)
        {
            self.remote_spoken.stop(&root);
            return Outcome::Uncertain;
        }
        guard.root = None;
        drop(guard);
        let runtime = self.clone();
        let key = root.clone();
        tokio::spawn(async move {
            runtime.stream_spoken_answer(&key, live, reply).await;
        });
        if !self
            .owned
            .durable_state_store
            .lock_connection("admit spoken prompt")
            .is_ok_and(|db| store::accepted(&db, &root).is_ok())
        {
            return Outcome::Uncertain;
        }
        Outcome::Started { root }
    }

    async fn stream_spoken_answer(&self, root: &str, live: Arc<Live>, mut reply: Reply) {
        let stream = async {
            while let Some(piece) = reply.next_piece(self).await {
                let spoken = piece.words(SHOWN_CHARS);
                if !spoken.is_empty() {
                    live.push(spoken);
                }
            }
            live.complete();
            std::future::pending::<()>().await;
        };
        tokio::select! {
            () = stream => {},
            () = async {
                while live.open() {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            } => {}
        }
        self.remote_spoken.stop(root);
    }
}

struct Admission<'a> {
    service: &'a Service,
    root: Option<&'a str>,
}
impl Drop for Admission<'_> {
    fn drop(&mut self) {
        if let Some(root) = self.root {
            self.service.stop(root);
        }
    }
}
