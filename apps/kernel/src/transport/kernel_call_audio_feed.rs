//! Downlink call audio streaming on the ordinary `WatchKernelResources` subscription (row 1052).
//!
//! Works over both local WebSocket and the encrypted relay with zero relay inspection; dropping the
//! feed on client disconnect automatically detaches the exclusive remote audio stream and returns
//! the call cleanly to the phone handset.

use std::sync::Arc;

use serde::Deserialize;
use tokio::sync::mpsc;

use crate::calls::RemoteAudioEvent;
use crate::local::KernelResourceWatch;
use crate::runtime::command::KernelCaller;
use crate::runtime::router::CommandRouter;
use crate::transport::kernel_protocol::{KernelEvent, KernelResourceChange};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CallAudioWatchParams {
    call_id: String,
    stream_id: String,
}

pub(super) struct CallAudioFeed {
    task: tokio::task::JoinHandle<()>,
    calls: Arc<crate::calls::CallService>,
    call_id: String,
    stream_id: String,
}

impl CallAudioFeed {
    pub(super) fn matches_authorized(
        &self,
        router: &CommandRouter,
        caller: &KernelCaller,
        watch: &KernelResourceWatch,
    ) -> bool {
        if !router.runtime_state().caller_is_call_owner(caller) || self.task.is_finished() {
            return false;
        }
        serde_json::from_value::<CallAudioWatchParams>(watch.params.clone()).is_ok_and(|parsed| {
            parsed.call_id == self.call_id && parsed.stream_id == self.stream_id
        })
    }
}

impl Drop for CallAudioFeed {
    fn drop(&mut self) {
        self.task.abort();
        self.calls
            .detach_remote_audio_on_drop(&self.call_id, &self.stream_id);
    }
}

pub(super) async fn start(
    router: Arc<CommandRouter>,
    caller: KernelCaller,
    watch: &KernelResourceWatch,
    events: mpsc::Sender<KernelEvent>,
) -> Result<(CallAudioFeed, KernelEvent), String> {
    if !router.runtime_state().caller_is_call_owner(&caller) {
        return Err("only the machine owner can stream call audio".into());
    }
    let parsed: CallAudioWatchParams = serde_json::from_value(watch.params.clone())
        .map_err(|error| format!("invalid call_audio watch: {error}"))?;
    let calls = Arc::clone(router.runtime_state().calls());
    let (info, mut rx) = calls
        .subscribe_remote_audio(&parsed.call_id, &parsed.stream_id)
        .map_err(|error| error.to_string())?;
    let params = watch.params.clone();
    let stream_id = info.stream_id.clone();
    let initial = KernelEvent::KernelResourceChanged {
        resource: "call_audio".into(),
        params: params.clone(),
        revision: format!("{stream_id}:0"),
        body: KernelResourceChange::Snapshot {
            data: serde_json::json!({
                "kind": "ready",
                "call_id": info.call_id,
                "stream_id": info.stream_id,
                "sample_rate_hz": info.sample_rate_hz,
                "channels": info.channels,
            }),
        },
    };
    let task = tokio::spawn(async move {
        let mut sequence: u64 = 0;
        loop {
            match rx.recv().await {
                Ok(event) => {
                    let ended = matches!(event, RemoteAudioEvent::Ended { .. });
                    sequence = sequence.wrapping_add(1);
                    let data = match serde_json::to_value(&event) {
                        Ok(data) => data,
                        Err(_) => continue,
                    };
                    let frame = KernelEvent::KernelResourceChanged {
                        resource: "call_audio".into(),
                        params: params.clone(),
                        revision: format!("{stream_id}:{sequence}"),
                        body: KernelResourceChange::Snapshot { data },
                    };
                    if events.send(frame).await.is_err() || ended {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    Ok((
        CallAudioFeed {
            task,
            calls,
            call_id: parsed.call_id,
            stream_id: parsed.stream_id,
        },
        initial,
    ))
}
