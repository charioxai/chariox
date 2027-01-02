// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The phone owns the microphone, the PIN pad and playback. Peers receive only the accepted words.
use super::super::remote_spoken::TIMEOUT;
use super::{spoken_pin_prompt_for_text, KernelRuntimeState, LockTalk, LockTalkState, SHOWN_CHARS};
use crate::local::LockTalkAgent;
use crate::transport::relay_peer::{spoken::*, RelayPeerRequest, RelayPeerResponse};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

struct Phone<'a> {
    runtime: &'a KernelRuntimeState,
    owner: &'a str,
    target: &'a LockTalkAgent,
    words: &'a str,
    locked: bool,
    talk_owner: crate::device::TalkDisplayToken,
}

struct Session<'a> {
    phone: &'a Phone<'a>,
    home: &'a str,
    link: mpsc::Sender<SpokenEvent>,
    root: Option<String>,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let Some(root) = self.root.take() {
            let _ = self.link.try_send(SpokenEvent {
                destination: self.home.into(),
                spoken_op_id: uuid::Uuid::new_v4().to_string(),
                body: Body::Request(Operation::Read {
                    root,
                    after: 0,
                    stop: true,
                }),
            });
        }
    }
}

pub(in super::super) struct RemoteSpokenHandle {
    home: String,
    link: mpsc::Sender<SpokenEvent>,
    root: Option<String>,
    pub(super) target: LockTalkAgent,
    pub(super) words: String,
    pub(super) locked: bool,
    requires_phone_pin: bool,
}

impl Drop for RemoteSpokenHandle {
    fn drop(&mut self) {
        if let Some(root) = self.root.take() {
            let _ = self.link.try_send(SpokenEvent {
                destination: self.home.clone(),
                spoken_op_id: uuid::Uuid::new_v4().to_string(),
                body: Body::Request(Operation::Read {
                    root,
                    after: 0,
                    stop: true,
                }),
            });
        }
    }
}

impl KernelRuntimeState {
    /// Hands off spoken words to a remote agent and returns as soon as `Operation::Start` is
    /// answered (`cal1` 1014670 #4 & #6): keeps the target from when the talk began even if the
    /// person later switched agents, and never waits for the remote answer in the FIFO queue.
    pub(super) async fn begin_remote_spoken(
        &self,
        owner: &str,
        target: &LockTalkAgent,
        words: String,
        locked: bool,
    ) -> Result<RemoteSpokenHandle, LockTalkState> {
        use LockTalkState::{DeliveryUncertain, Failed, RemoteOlder, RemoteUnreachable as Offline};
        let home = target.kernel_id.as_deref().ok_or(Offline)?;
        self.ensure_notification_home_role().map_err(|_| Offline)?;
        let config = self.owned.config_projection.snapshot();
        if home.is_empty()
            || home == config.daemon_id
            || home.starts_with("slice:")
            || !crate::runtime::cloud_relay_control::active_cloud_profile(&config)
                .is_some_and(|p| p.user_id == owner)
        {
            return Err(Offline);
        }
        let value = uuid::Uuid::new_v4().to_string();
        let ping = self.send_same_owner_peer_request(
            owner,
            home,
            RelayPeerRequest::Ping {
                value: value.clone(),
            },
            TIMEOUT,
        );
        let Ok(Ok(RelayPeerResponse::Pong {
            value: echo,
            daemon_id,
            relay_peer_protocol_version,
        })) = tokio::time::timeout(TIMEOUT, ping).await
        else {
            return Err(Offline);
        };
        if echo != value || daemon_id != home {
            return Err(Offline);
        }
        if relay_peer_protocol_version.unwrap_or_default() < VERSION {
            return Err(RemoteOlder);
        }
        let link = self.remote_spoken.channel().ok_or(Offline)?;
        let phone = Phone {
            runtime: self,
            owner,
            target,
            words: &words,
            locked,
            talk_owner: crate::device::TalkDisplayToken::default(),
        };
        let session = Session {
            phone: &phone,
            home,
            link: link.clone(),
            root: None,
        };
        if !matches!(session.call(Operation::Probe).await, Some(Outcome::Ready)) {
            return Err(Offline);
        }
        let device = self.device_services();
        if owner != self.kernel_owner_user_id() {
            return Err(Failed);
        }
        let requires_phone_pin = device.is_locked() && device.is_pin_configured();
        let start = Start {
            request_id: uuid::Uuid::new_v4().to_string(),
            room: target.session_id.clone(),
            agent: target.agent_id.clone(),
            words: words.clone(),
            locked: device.is_locked(),
            requires_phone_pin,
        };
        let root = match session.call(Operation::Start(start)).await {
            Some(Outcome::Started { root }) => root,
            Some(Outcome::Refused) => return Err(Failed),
            _ => return Err(DeliveryUncertain),
        };
        drop(session);
        Ok(RemoteSpokenHandle {
            home: home.to_owned(),
            link,
            root: Some(root),
            target: target.clone(),
            words,
            locked,
            requires_phone_pin,
        })
    }

    pub(super) async fn show_remote_spoken_error(
        &self,
        owner: &str,
        target: &LockTalkAgent,
        words: &str,
        locked: bool,
        talk_owner: crate::device::TalkDisplayToken,
        state: LockTalkState,
    ) {
        let device = self.device_services();
        let may_draw = device.is_locked() == locked;
        let may_speak = locked || !device.is_locked();
        if !may_draw && !may_speak {
            return;
        }
        if may_draw {
            let phone = Phone {
                runtime: self,
                owner,
                target,
                words,
                locked,
                talk_owner,
            };
            phone.show(state, "");
        }
        if !may_speak {
            return;
        }
        let reason = match state {
            LockTalkState::RemoteOlder => {
                "Update this agent’s machine to talk to it from the phone."
            }
            LockTalkState::RemoteUnreachable => "I can’t reach this agent’s machine.",
            LockTalkState::DeliveryUncertain => "I can’t tell whether the message arrived.",
            _ => "That did not work.",
        };
        self.speak_locked_notice_aloud(owner, reason).await;
    }

    pub(super) async fn stream_remote_spoken(
        &self,
        owner: &str,
        mut handle: RemoteSpokenHandle,
        talk_owner: crate::device::TalkDisplayToken,
        notice: &str,
    ) {
        let phone = Phone {
            runtime: self,
            owner,
            target: &handle.target,
            words: &handle.words,
            locked: handle.locked,
            talk_owner,
        };
        let (say, rx) = mpsc::unbounded_channel();
        if !notice.is_empty() {
            phone.show(LockTalkState::Thinking, notice);
            let _ = say.send(notice.to_owned());
        }
        let root = handle.root.take().unwrap_or_default();
        let mut session = Session {
            phone: &phone,
            home: &handle.home,
            link: handle.link.clone(),
            root: Some(root.clone()),
        };
        let prestarted_speaker = self.prestart_talk_speaker(owner);
        let (outcome, _) = tokio::join!(
            phone.read_started(&mut session, root, handle.requires_phone_pin, say),
            self.say_sentences_with_speaker(owner, rx, Instant::now(), prestarted_speaker)
        );
        match outcome {
            Ok(answer) => phone.show(LockTalkState::Answered, &answer),
            Err(state) => {
                self.show_remote_spoken_error(
                    owner,
                    &handle.target,
                    &handle.words,
                    handle.locked,
                    talk_owner,
                    state,
                )
                .await;
            }
        }
    }
}

impl Phone<'_> {
    fn show(&self, state: LockTalkState, answer: &str) {
        let device = self.runtime.device_services();
        if self.locked == device.is_locked() {
            device.show_talk_for(
                self.talk_owner,
                Some(LockTalk {
                    agent: self
                        .target
                        .name
                        .clone()
                        .unwrap_or_else(|| self.target.agent_id.clone()),
                    words: self.words.into(),
                    answer: answer.into(),
                    ..LockTalk::new(state)
                }),
            );
        }
    }

    async fn read_started(
        &self,
        session: &mut Session<'_>,
        root: String,
        requires_phone_pin: bool,
        say: mpsc::UnboundedSender<String>,
    ) -> Result<String, LockTalkState> {
        use LockTalkState::{Failed, RemoteUnreachable as Offline};
        let device = self.runtime.device_services();
        let mut after = 0;
        let mut answer = String::new();
        let mut waiting = None;
        let mut cancel = device.subscribe_pin_wait_cancelled();
        cancel.borrow_and_update();
        let mut lock = device.subscribe_lock_changes();
        let may_speak = || self.locked || !device.is_locked();
        loop {
            if !may_speak() {
                return Ok(answer);
            }
            let read = Operation::Read {
                root: root.clone(),
                after,
                stop: false,
            };
            let Some(Outcome::Page(page)) = session.call(read).await else {
                return Err(Offline);
            };
            for (seq, text) in page.pieces {
                if !may_speak() {
                    return Ok(answer);
                }
                if seq <= after {
                    continue;
                }
                if seq != after + 1 {
                    return Err(Offline);
                }
                after = seq;
                if answer.chars().count() < SHOWN_CHARS {
                    if !answer.is_empty() {
                        answer.push(' ');
                    }
                    answer.push_str(&text);
                    if waiting.is_none() {
                        self.show(LockTalkState::Answering, &answer);
                    }
                }
                say.send(text).map_err(|_| Failed)?;
            }
            if let Some(question) = page.question {
                if !requires_phone_pin {
                    return Err(Failed);
                }
                let opened = if device.is_locked() {
                    if waiting.as_ref() != Some(&question) {
                        let _ = *cancel.borrow_and_update();
                        self.show(LockTalkState::WaitsForUnlock, &answer);
                        say.send(spoken_pin_prompt_for_text(self.words).into())
                            .map_err(|_| Failed)?;
                        waiting = Some(question.clone());
                    }
                    tokio::select! {
                        biased;
                        _=cancel.changed()=>false,
                        result=lock.wait_for(|locked| !*locked)=>{if result.is_err(){return Err(Offline);}continue;},
                        ()=tokio::time::sleep(Duration::from_millis(500))=>continue,
                    }
                } else {
                    // A PIN clears Chariox's lock. The shell can still be locked.
                    !pin_cancelled(&mut cancel, waiting.as_ref(), &question) && !device.is_locked()
                };
                if !matches!(
                    session
                        .call(Operation::Finish {
                            root: root.clone(),
                            question,
                            opened
                        })
                        .await,
                    Some(Outcome::Finished)
                ) {
                    return Err(Offline);
                }
                waiting = None;
                self.show(LockTalkState::Thinking, &answer);
            } else if page.done {
                return Ok(answer);
            } else if waiting.take().is_some() {
                self.show(LockTalkState::Thinking, &answer);
            }
        }
    }
}

fn pin_cancelled(
    cancel: &mut tokio::sync::watch::Receiver<u64>,
    waiting: Option<&Question>,
    question: &Question,
) -> bool {
    if waiting != Some(question) {
        // This question never displayed a pad. Ignore a dismissal from the previous one.
        cancel.borrow_and_update();
    }
    cancel.has_changed().unwrap_or(true)
}

impl Session<'_> {
    async fn call(&self, op: Operation) -> Option<Outcome> {
        let r = self.phone.runtime;
        if r.kernel_owner_user_id() != self.phone.owner {
            return None;
        }
        r.remote_spoken
            .call(&self.link, self.phone.owner, self.home, op)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_belongs_only_to_the_displayed_question() {
        let (tx, mut cancel) = tokio::sync::watch::channel(0_u64);
        let q = Question {
            id: "one".into(),
            prompt: "turn".into(),
        };
        let next = Question {
            id: "two".into(),
            prompt: "turn".into(),
        };
        tx.send_replace(1);
        assert!(pin_cancelled(&mut cancel, Some(&q), &q));
        assert!(!pin_cancelled(&mut cancel, Some(&q), &next));
        tx.send_replace(2);
        assert!(!pin_cancelled(&mut cancel, None, &next));
        drop(tx);
        assert!(pin_cancelled(&mut cancel, Some(&next), &next));
    }
}
