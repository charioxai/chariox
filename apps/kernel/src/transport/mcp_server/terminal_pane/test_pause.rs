// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Deterministic interleavings on the real MCP HTTP path; absent from production builds.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use tokio::sync::oneshot;

use crate::runtime::router::CommandRouter;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Point {
    AnswerTaken,
    FeedReadBehindOffer,
    OwnerBeforeFeedRead,
}

pub fn offer_is_open(router: &Arc<CommandRouter>, run_id: &str) -> bool {
    let panes = super::RUN_PANES.lock().unwrap();
    let pane = panes
        .get(&(super::router_key(router), run_id.to_string()))
        .expect("the live run has pane state");
    let state = pane.state.lock().unwrap();
    state.open.is_some()
}

struct Pause {
    reached: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
}

type Key = (usize, String, Point);
static PAUSES: LazyLock<Mutex<HashMap<Key, Pause>>> = LazyLock::new(Default::default);

pub struct Guard {
    key: Key,
    reached: Option<oneshot::Receiver<()>>,
    resume: Option<oneshot::Sender<()>>,
}

pub fn pause(router: &Arc<CommandRouter>, id: &str, point: Point) -> Guard {
    let key = (super::router_key(router), id.to_string(), point);
    let (reached, ready) = oneshot::channel();
    let (resume, wait) = oneshot::channel();
    assert!(PAUSES
        .lock()
        .unwrap()
        .insert(
            key.clone(),
            Pause {
                reached,
                resume: wait
            }
        )
        .is_none());
    Guard {
        key,
        reached: Some(ready),
        resume: Some(resume),
    }
}

impl Guard {
    pub async fn reached(&mut self) {
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            self.reached.take().unwrap(),
        )
        .await
        .expect("the HTTP path reaches the chosen interleaving")
        .expect("the checkpoint remains live");
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        PAUSES.lock().unwrap().remove(&self.key);
        if let Some(resume) = self.resume.take() {
            let _ = resume.send(());
        }
    }
}

pub async fn at(router_key: usize, id: &str, point: Point) {
    let pause = PAUSES
        .lock()
        .unwrap()
        .remove(&(router_key, id.to_string(), point));
    if let Some(pause) = pause {
        let _ = pause.reached.send(());
        let _ = pause.resume.await;
    }
}
