//! MP-08/MP-10/MP-11: reserve browser input order before concurrent task polling.
//! This is scheduling only; the normal kernel caller/document admission remains.
//! Row 1770: "send now" of waiting messages keeps its order the same way, up to the agent's line.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

pub const LIMIT: usize = 128;

#[derive(Default)]
pub struct BrowserInputOrder(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    tails: HashMap<String, (u64, oneshot::Receiver<()>)>,
    next: u64,
    pending: usize,
}

impl std::fmt::Debug for BrowserInputOrder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserInputOrder").finish_non_exhaustive()
    }
}

pub struct Turn {
    order: Arc<Mutex<State>>,
    key: String,
    id: u64,
    previous: Option<oneshot::Receiver<()>>,
    done: Option<oneshot::Sender<()>>,
}

impl BrowserInputOrder {
    pub fn reserve(&self, key: String) -> Option<Turn> {
        self.reserve_with_limit(key, LIMIT)
    }

    // The connector already caps pending payloads. The handler applies the
    // separate browser input limit when it admits the request.
    pub fn reserve_payload(&self, key: String) -> Turn {
        self.reserve_with_limit(key, usize::MAX)
            .expect("payload dispatch has no input limit")
    }

    fn reserve_with_limit(&self, key: String, limit: usize) -> Option<Turn> {
        let mut state = self.0.lock().expect("browser input order poisoned");
        if state.pending >= limit {
            return None;
        }
        state.next = state.next.wrapping_add(1);
        let id = state.next;
        let (done, ready) = oneshot::channel();
        let previous = state
            .tails
            .insert(key.clone(), (id, ready))
            .map(|(_, ready)| ready);
        state.pending += 1;
        Some(Turn {
            order: self.0.clone(),
            key,
            id,
            previous,
            done: Some(done),
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_pending_count(&self) -> usize {
        self.0.lock().expect("browser input order poisoned").pending
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_tails_empty(&self) -> bool {
        self.0
            .lock()
            .expect("browser input order poisoned")
            .tails
            .is_empty()
    }
}

tokio::task_local! {
    /// The turn of the browser input or "send now" this task serves.
    static INPUT_TURN: std::cell::RefCell<Option<Turn>>;
}

/// Row 1770: the order key of a "send now": one line per agent, whoever presses.
pub fn send_now_key(request: &crate::local::LocalDaemonRequest) -> Option<String> {
    let crate::local::LocalDaemonRequest::SteerQueuedPrompt(request) = request else {
        return None;
    };
    Some(format!("send-now:{}", request.target_agent_id))
}

/// Serve one request while holding its input turn; the turn ends with the request unless
/// `release_input_turn` gives it back earlier.
/// The request comes boxed: it is large, and each layer around it would move it over the
/// worker's stack.
pub async fn serve_holding<F: std::future::Future>(
    turn: Option<Turn>,
    request: std::pin::Pin<Box<F>>,
) -> F::Output {
    INPUT_TURN
        .scope(std::cell::RefCell::new(turn), request)
        .await
}

/// PERF_AUDIT 4.2.2: what is left of this browser input only reads (its Chrome window follow), so
/// later input on its lane may start; a typed burst no longer waits one window read per key.
/// A "send now" gives its turn back once it stands in the agent's line.
pub fn release_input_turn() {
    let _ = INPUT_TURN.try_with(|turn| drop(turn.borrow_mut().take()));
}

impl Turn {
    /// Wait for earlier input on this key. A mirror read then gives its turn back
    /// before it runs, so later input never waits for it (protocol 516).
    pub async fn enter(mut self, read: bool) -> Option<Self> {
        self.ready().await;
        (!read).then_some(self)
    }

    pub async fn ready(&mut self) {
        if let Some(previous) = self.previous.as_mut() {
            let _ = previous.await;
        }
        self.previous = None;
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let order = self.order.clone();
        let key = std::mem::take(&mut self.key);
        let id = self.id;
        let done = self.done.take();
        let finish = move || {
            let mut state = order.lock().expect("browser input order poisoned");
            state.pending -= 1;
            if state.tails.get(&key).is_some_and(|(tail, _)| *tail == id) {
                state.tails.remove(&key);
            }
            drop(done);
        };
        // Cancelling a queued turn cannot release its successor ahead of the
        // still-active predecessor. Keep that chain and its capacity accounted.
        if let Some(previous) = self.previous.take() {
            tokio::spawn(async move {
                let _ = previous.await;
                finish();
            });
        } else {
            finish();
        }
    }
}
