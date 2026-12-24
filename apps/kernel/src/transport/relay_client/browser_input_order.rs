//! MP-08/MP-10/MP-11: reserve browser input order before concurrent task polling.
//! This is scheduling only; the normal kernel caller/document admission remains.
//! Row 1770: "send now" of waiting messages keeps its order the same way, up to the agent's line.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

const LIMIT: usize = 128;
#[derive(Default)]
pub(crate) struct BrowserInputOrder(Arc<Mutex<State>>);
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
pub(crate) struct Turn {
    order: Arc<Mutex<State>>,
    key: String,
    id: u64,
    previous: Option<oneshot::Receiver<()>>,
    done: Option<oneshot::Sender<()>>,
}
impl BrowserInputOrder {
    pub(super) fn reserve(&self, key: String) -> Option<Turn> {
        self.reserve_with_limit(key, LIMIT)
    }

    // The connector already caps pending payloads. The handler applies the
    // separate browser input limit when it admits the request.
    pub(crate) fn reserve_payload(&self, key: String) -> Turn {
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
}
tokio::task_local! {
    /// The turn of the browser input or "send now" this task serves.
    static INPUT_TURN: std::cell::RefCell<Option<Turn>>;
}
/// Row 1770: the order key of a "send now": one line per agent, whoever presses.
pub(crate) fn send_now_key(request: &crate::local::LocalDaemonRequest) -> Option<String> {
    let crate::local::LocalDaemonRequest::SteerQueuedPrompt(request) = request else {
        return None;
    };
    Some(format!("send-now:{}", request.target_agent_id))
}
/// Serve one request while holding its input turn; the turn ends with the request unless
/// `release_input_turn` gives it back earlier.
/// The request comes boxed: it is large, and each layer around it would move it over the
/// worker's stack.
pub(crate) async fn serve_holding<F: std::future::Future>(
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
pub(crate) fn release_input_turn() {
    let _ = INPUT_TURN.try_with(|turn| drop(turn.borrow_mut().take()));
}
impl Turn {
    /// Wait for earlier input on this key. A mirror read then gives its turn back
    /// before it runs, so later input never waits for it (protocol 516).
    pub(crate) async fn enter(mut self, read: bool) -> Option<Self> {
        self.ready().await;
        (!read).then_some(self)
    }
    pub(super) async fn ready(&mut self) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{timeout, Duration};
    #[tokio::test]
    async fn mp08_reservation_order_survives_reverse_task_polling() {
        let order = BrowserInputOrder::default();
        let mut first = order.reserve("tab".into()).unwrap();
        let mut second = order.reserve("tab".into()).unwrap();
        let mut third = order.reserve("tab".into()).unwrap();
        assert!(timeout(Duration::from_millis(5), third.ready())
            .await
            .is_err());
        assert!(timeout(Duration::from_millis(5), second.ready())
            .await
            .is_err());
        first.ready().await;
        drop(first);
        second.ready().await;
        assert!(timeout(Duration::from_millis(5), third.ready())
            .await
            .is_err());
        drop(second);
        third.ready().await;
        drop(third);
        assert_eq!(order.0.lock().unwrap().pending, 0);
        assert!(order.0.lock().unwrap().tails.is_empty());
    }
    #[tokio::test]
    async fn mp11_cancelled_queued_turn_cannot_skip_an_active_predecessor() {
        let order = BrowserInputOrder::default();
        let mut first = order.reserve("tab".into()).unwrap();
        first.ready().await;
        let second = order.reserve("tab".into()).unwrap();
        let mut third = order.reserve("tab".into()).unwrap();
        drop(second);
        assert!(timeout(Duration::from_millis(5), third.ready())
            .await
            .is_err());
        assert_eq!(order.0.lock().unwrap().pending, 3);
        drop(first);
        third.ready().await;
        drop(third);
        assert_eq!(order.0.lock().unwrap().pending, 0);
    }
    #[tokio::test]
    async fn mp08_a_released_input_turn_lets_the_next_key_enter_during_its_follow() {
        let order = BrowserInputOrder::default();
        let mut first = order.reserve("tab".into()).unwrap();
        first.ready().await;
        let mut second = order.reserve("tab".into()).unwrap();
        serve_holding(
            Some(first),
            Box::pin(async {
                assert!(timeout(Duration::from_millis(5), second.ready())
                    .await
                    .is_err());
                release_input_turn();
                timeout(Duration::from_millis(50), second.ready())
                    .await
                    .expect("the next key enters while the first input's follow still runs");
            }),
        )
        .await;
        drop(second);
        assert_eq!(order.0.lock().unwrap().pending, 0);
    }
    #[tokio::test]
    async fn row_1770_a_large_request_stays_off_the_stack_of_its_connection() {
        let request = Box::pin(async {
            let large = [7_u8; 256 * 1024];
            tokio::task::yield_now().await;
            large.iter().map(|byte| usize::from(*byte)).sum::<usize>()
        });
        let served = serve_holding(None, request);
        let bytes = std::mem::size_of_val(&served);
        assert!(bytes <= 1024, "serving takes {bytes} bytes of stack");
        assert_eq!(served.await, 7 * 256 * 1024);
    }
    #[tokio::test]
    async fn mp08_a_released_read_turn_never_holds_later_input() {
        let order = BrowserInputOrder::default();
        let mut key = order.reserve("mirror".into()).unwrap();
        key.ready().await;
        let mut read = order.reserve("mirror".into()).unwrap();
        let mut next = order.reserve("mirror".into()).unwrap();
        assert!(timeout(Duration::from_millis(5), read.ready())
            .await
            .is_err());
        drop(key);
        read.ready().await;
        drop(read);
        timeout(Duration::from_millis(5), next.ready())
            .await
            .unwrap();
        drop(next);
        assert_eq!(order.0.lock().unwrap().pending, 0);
    }
    #[tokio::test]
    async fn mp08_other_tabs_and_noninput_work_stay_independent() {
        let order = BrowserInputOrder::default();
        let held = order.reserve("first".into()).unwrap();
        let mut other = order.reserve("second".into()).unwrap();
        timeout(Duration::from_millis(5), other.ready())
            .await
            .unwrap();
        drop(held);
        drop(other);
    }
    #[tokio::test]
    async fn mp11_bounded_queue_releases_capacity_after_settlement() {
        let order = BrowserInputOrder::default();
        let mut turns = (0..LIMIT)
            .map(|i| order.reserve(i.to_string()).unwrap())
            .collect::<Vec<_>>();
        assert!(order.reserve("overload".into()).is_none());
        for turn in &mut turns {
            turn.ready().await;
        }
        drop(turns);
        assert!(order.reserve("fresh".into()).is_some());
    }
}
