//! Tells a target kernel when the grant behind forwarded work ends.
//!
//! Pending exec work, windows and popups share the target requester lease.
//! That grant lives here, so this kernel reports its end: the target then ends the
//! request through the same path a local grant's end takes.
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{KernelGateway, Origin};
use crate::device_shared::call_policy::MAX_CALL_DURATION_SECS;
use crate::local::{
    LocalDaemonRequest, RenewKernelSudoRequesterRequest, RevokeKernelAccessGrantRequest,
};
use crate::runtime::kernel_access::REMOTE_REQUESTER_RENEW_EVERY;

const GRANT_POLL: Duration = Duration::from_millis(500);
const FIRST_REPORTS: u32 = 4;
const REPORT_RETRY: Duration = Duration::from_secs(3);
/// A call that the target's own agent leads goes on there without a word from here, so the report
/// is repeated for as long as a call can last.
const REPORT_FOR: Duration = Duration::from_secs(MAX_CALL_DURATION_SECS as u64);
static REPORT_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub struct RequesterWatch {
    watched: Mutex<HashSet<(String, String)>>,
}

impl KernelGateway {
    /// Starts reporting the end of `origin`'s grant to `target`, once per pair.
    pub fn watch_requester_grant(self: &Arc<Self>, target: &str, origin: &Origin) {
        let pair = (target.to_string(), origin.grant_id.clone());
        if !self
            .requester_watch
            .watched
            .lock()
            .expect("requester watch poisoned")
            .insert(pair.clone())
        {
            return;
        }
        let origin = Origin {
            grant_id: origin.grant_id.clone(),
            harness: origin.harness.clone(),
            background_work: origin.background_work.clone(),
        };
        tokio::spawn(Arc::clone(self).report_grant_end(pair.0, origin));
    }

    /// Keeps the target's lease on the requester fresh while the grant lives, then tells it
    /// the grant ended. While neither arrives (this kernel killed, a partition), the target's own
    /// lease lapses: it accepts nothing new and ends what needs this machine.
    async fn report_grant_end(self: Arc<Self>, target: String, origin: Origin) {
        let mut next_renewal = tokio::time::Instant::now() + REMOTE_REQUESTER_RENEW_EVERY;
        let mut unknown_answers = 0_u32;
        loop {
            tokio::time::sleep(GRANT_POLL).await;
            self.runtime_state.sweep_kernel_access();
            if self
                .runtime_state
                .gateway_origin(&origin.grant_id)
                .is_none()
            {
                break;
            }
            if tokio::time::Instant::now() >= next_renewal {
                next_renewal += REMOTE_REQUESTER_RENEW_EVERY;
                // The first renewal can overtake a request still being delivered, so only a
                // target that twice answers it does not know the requester ends the watch.
                if self.renew_lease(&target, &origin).await {
                    unknown_answers = 0;
                } else {
                    unknown_answers += 1;
                    if unknown_answers >= 2 {
                        self.unwatch(&target, &origin);
                        return;
                    }
                }
            }
        }
        let request = LocalDaemonRequest::RevokeKernelAccessGrant(RevokeKernelAccessGrantRequest {
            grant_id: Some(origin.grant_id.clone()),
        });
        let since = tokio::time::Instant::now();
        for attempt in 1_u32.. {
            let command_id = next_command_id("gw-grant-ended");
            match self
                .forward_grant_ended(&target, &origin, &command_id, &request)
                .await
            {
                Ok(_) => break,
                Err(error) if since.elapsed() >= REPORT_FOR => {
                    tracing::warn!(code = error.code(), detail = %error.message(), target = %target, "could not tell the kernel a requester's grant ended; its lease lapses without renewals");
                    break;
                }
                Err(_) if attempt < FIRST_REPORTS => tokio::time::sleep(REPORT_RETRY).await,
                Err(_) => tokio::time::sleep(REMOTE_REQUESTER_RENEW_EVERY).await,
            }
        }
        self.unwatch(&target, &origin);
    }

    /// False only when the target answered that it does not know the requester; a lost
    /// renewal counts as renewed, since the next one may get through.
    async fn renew_lease(&self, target: &str, origin: &Origin) -> bool {
        let request =
            LocalDaemonRequest::RenewKernelSudoRequester(RenewKernelSudoRequesterRequest {});
        let command_id = next_command_id("gw-lease");
        match self
            .forward_grant_ended(target, origin, &command_id, &request)
            .await
        {
            Ok(value) => value
                .get("KernelSudoRequesterRenewed")
                .and_then(|renewed| renewed.get("renewed"))
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
            Err(_) => true,
        }
    }

    fn unwatch(&self, target: &str, origin: &Origin) {
        self.requester_watch
            .watched
            .lock()
            .expect("requester watch poisoned")
            .remove(&(target.to_string(), origin.grant_id.clone()));
    }
}

fn next_command_id(prefix: &str) -> String {
    format!(
        "{prefix}-{}",
        REPORT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}
