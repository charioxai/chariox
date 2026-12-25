//! Re-export of `chariox_kernel_base::transport::browser_input_order`; unit tests stay here so
//! test paths remain unchanged.
#[cfg(all(test, feature = "test-group-surface"))]
use chariox_kernel_base::transport::browser_input_order::{release_input_turn, LIMIT};
pub(crate) use chariox_kernel_base::transport::browser_input_order::{
    send_now_key, serve_holding, BrowserInputOrder,
};

#[cfg(feature = "test-group-surface")]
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
        assert_eq!(order.test_pending_count(), 0);
        assert!(order.test_tails_empty());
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
        assert_eq!(order.test_pending_count(), 3);
        drop(first);
        third.ready().await;
        drop(third);
        assert_eq!(order.test_pending_count(), 0);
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
        assert_eq!(order.test_pending_count(), 0);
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
        assert_eq!(order.test_pending_count(), 0);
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
