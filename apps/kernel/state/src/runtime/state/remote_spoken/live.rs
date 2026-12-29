// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! One in-memory link between admitted work and the phone. No approval survives a disconnect.
use super::{Binding, Page, Question};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, Notify};
const TTL: Duration = Duration::from_secs(12);

pub(super) struct Live {
    pub who: Binding,
    data: Mutex<Data>,
    changed: Notify,
}

struct Data {
    last_read: Instant,
    closed: bool,
    done: bool,
    sequence: u64,
    pieces: VecDeque<(u64, String)>,
    questions: VecDeque<(Question, oneshot::Sender<bool>)>,
}

impl Data {
    fn open(&mut self) -> bool {
        if self.last_read.elapsed() >= TTL {
            self.closed = true;
        }
        if self.closed {
            self.questions.clear();
        }
        !self.closed
    }

    fn question(&mut self) -> Option<Question> {
        self.questions.retain(|(_, tx)| !tx.is_closed());
        self.questions.front().map(|(q, _)| q.clone())
    }
}

impl Live {
    pub fn new(who: Binding) -> Self {
        Self {
            who,
            data: Mutex::new(Data {
                last_read: Instant::now(),
                closed: false,
                done: false,
                sequence: 0,
                pieces: VecDeque::new(),
                questions: VecDeque::new(),
            }),
            changed: Notify::new(),
        }
    }

    pub fn open(&self) -> bool {
        self.data.lock().is_ok_and(|mut d| d.open())
    }

    pub fn close(&self) {
        if let Ok(mut d) = self.data.lock() {
            d.closed = true;
            d.questions.clear();
        }
        self.changed.notify_waiters();
    }

    pub fn complete(&self) {
        if let Ok(mut d) = self.data.lock() {
            d.done = true;
        }
        self.changed.notify_one();
    }

    pub fn push(&self, text: String) {
        if let Ok(mut d) = self.data.lock() {
            if d.pieces.len() >= 256 {
                drop(d);
                self.close();
                return;
            }
            d.sequence += 1;
            let seq = d.sequence;
            d.pieces.push_back((seq, text));
        }
        self.changed.notify_one();
    }

    pub async fn read(&self, after: u64) -> Option<Page> {
        for wait in [true, false] {
            let change = self.changed.notified();
            {
                let mut d = self.data.lock().ok()?;
                if !d.open() || after > d.sequence {
                    return None;
                }
                d.last_read = Instant::now();
                while d.pieces.front().is_some_and(|(seq, _)| *seq <= after) {
                    d.pieces.pop_front();
                }
                let question = d.question();
                if !wait || question.is_some() || !d.pieces.is_empty() || d.done {
                    let done = d.done && question.is_none() && d.pieces.len() <= 16;
                    return Some(Page {
                        pieces: d.pieces.iter().take(16).cloned().collect(),
                        question,
                        done,
                    });
                }
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), change).await;
        }
        None
    }

    pub async fn ask(self: &Arc<Self>, prompt: &str) -> bool {
        let (tx, rx) = oneshot::channel();
        {
            let Ok(mut d) = self.data.lock() else {
                return false;
            };
            if !d.open() || d.done {
                return false;
            }
            d.questions.push_back((
                Question {
                    id: uuid::Uuid::new_v4().to_string(),
                    prompt: prompt.into(),
                },
                tx,
            ));
        }
        self.changed.notify_one();
        rx.await.unwrap_or(false) && self.open()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn question(&self) -> Option<Question> {
        self.data.lock().ok()?.question()
    }

    pub fn finish(&self, q: &Question, opened: bool) -> bool {
        let Ok(mut d) = self.data.lock() else {
            return false;
        };
        if !d.open() || d.question().as_ref() != Some(q) {
            return false;
        }
        d.questions
            .pop_front()
            .is_some_and(|(_, tx)| tx.send(opened).is_ok())
    }
}
