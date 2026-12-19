//! Row 1248: one live voice conversation's state, captions and audio on the ordinary `WatchKernelResources`
//! subscription, the same way call audio reaches a client (row 1052). Works over the local WebSocket and the
//! encrypted relay; when the client goes away the conversation ends after a short grace.
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc};

use crate::local::{KernelResourceWatch, VoiceConversationFeedEvent, VOICE_CONVERSATION_RESOURCE};
use crate::runtime::command::{caller_user_id, KernelCaller};
use crate::runtime::router::CommandRouter;
use crate::transport::kernel_protocol::{KernelEvent, KernelResourceChange};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct VoiceConversationWatchParams {
    conversation_id: String,
}

pub(super) struct VoiceConversationFeed {
    task: tokio::task::JoinHandle<()>,
    owner_id: String,
    conversation_id: String,
}

impl VoiceConversationFeed {
    pub(super) fn matches(&self, caller: &KernelCaller, watch: &KernelResourceWatch) -> bool {
        !self.task.is_finished()
            && caller_user_id(caller) == self.owner_id
            && serde_json::from_value::<VoiceConversationWatchParams>(watch.params.clone())
                .is_ok_and(|parsed| parsed.conversation_id == self.conversation_id)
    }
}

impl Drop for VoiceConversationFeed {
    fn drop(&mut self) {
        // Aborting drops the conversation watch, which ends an unwatched conversation after its grace.
        self.task.abort();
    }
}

fn change(
    params: &serde_json::Value,
    sequence: u64,
    conversation_id: &str,
    event: &VoiceConversationFeedEvent,
) -> Option<KernelEvent> {
    Some(KernelEvent::KernelResourceChanged {
        resource: VOICE_CONVERSATION_RESOURCE.into(),
        params: params.clone(),
        revision: format!("{conversation_id}:{sequence}"),
        body: KernelResourceChange::Snapshot {
            data: serde_json::to_value(event).ok()?,
        },
    })
}

pub(super) fn start(
    router: &CommandRouter,
    caller: &KernelCaller,
    watch: &KernelResourceWatch,
    events: mpsc::Sender<KernelEvent>,
) -> Result<(VoiceConversationFeed, KernelEvent), String> {
    let parsed: VoiceConversationWatchParams = serde_json::from_value(watch.params.clone())
        .map_err(|error| format!("invalid voice_conversation watch: {error}"))?;
    let owner_id = caller_user_id(caller);
    let mut conversation = router
        .runtime_state()
        .voice_conversations()
        .watch(&owner_id, &parsed.conversation_id)
        .map_err(|error| error.to_string())?;
    let params = watch.params.clone();
    let conversation_id = parsed.conversation_id.clone();
    let initial = change(
        &params,
        0,
        &conversation_id,
        &VoiceConversationFeedEvent::Ready {
            conversation: conversation.view.clone(),
        },
    )
    .ok_or_else(|| "the conversation could not be encoded".to_owned())?;
    let task = tokio::spawn(async move {
        let mut sequence: u64 = 0;
        loop {
            let event = match conversation.events.recv().await {
                Ok(event) => event,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            let ended = matches!(event, VoiceConversationFeedEvent::Ended { .. });
            sequence += 1;
            let Some(frame) = change(&params, sequence, &conversation_id, &event) else {
                continue;
            };
            if events.send(frame).await.is_err() || ended {
                return;
            }
        }
    });
    Ok((
        VoiceConversationFeed {
            task,
            owner_id,
            conversation_id: parsed.conversation_id,
        },
        initial,
    ))
}
