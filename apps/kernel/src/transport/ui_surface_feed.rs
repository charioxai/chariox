//! Protocol 1025: the task of one `ui_surface` subscription. It holds the surface's stream, so the surface lives
//! exactly as long as this task, and sends the calls pushed to that surface plus a heartbeat.
use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

use crate::runtime::ui_surface::{UiSurfaceStream, UI_SURFACE_SENTINEL_ID};
use crate::transport::kernel_protocol::KernelEvent;

/// Runs until `emit` reports the subscription gone; then the stream drops and its surface ends.
pub(crate) async fn run_ui_surface_feed<E, F>(
    mut stream: UiSurfaceStream,
    heartbeat_interval: Duration,
    mut emit: E,
) where
    E: FnMut(KernelEvent) -> F,
    F: Future<Output = bool>,
{
    let mut next_heartbeat = Instant::now();
    loop {
        let event = tokio::select! {
            event = stream.events.recv() => match event {
                Some(event) => event,
                None => return,
            },
            () = tokio::time::sleep_until(next_heartbeat) => {
                next_heartbeat = Instant::now() + heartbeat_interval;
                KernelEvent::Heartbeat { session_id: UI_SURFACE_SENTINEL_ID.to_string() }
            }
        };
        if !emit(event).await {
            return;
        }
    }
}
