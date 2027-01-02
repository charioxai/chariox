// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 2776: the owner took the acceptance of an outside agent back here, and another machine gave
//! it. Tells the owner's other machines, and that one as soon as it can be reached.
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use super::{KernelGateway, Origin, REQUEST_COUNTER, REQUEST_DEADLINE};
use crate::local::{GatewayKernelStatus, LocalDaemonRequest, RevokeKernelAccessGrantRequest};
use crate::runtime::kernel_access::AgentOfAnotherMachine;
use crate::runtime::state::reach::OWNER_GRANT_PREFIX;

/// A machine that sleeps for a moment is told in between; one that is off speaks when it is back.
const SOON: Duration = Duration::from_secs(10);
const SOON_TRIES: u32 = 30;
const LATER: Duration = Duration::from_secs(5 * 60);
/// A machine that was not reached for this long is gone; its agent stays refused here. Counted from
/// the start of this kernel, so that no wrong clock ends it.
const TELL_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

impl KernelGateway {
    /// After a start: goes on with what was not told before.
    pub fn resume_taken_back(self: &Arc<Self>) {
        for agent in self.runtime_state.taken_back_to_pass_on() {
            self.pass_on_taken_back(agent);
        }
    }

    pub fn pass_on_taken_back(self: &Arc<Self>, agent: AgentOfAnotherMachine) {
        tokio::spawn(Arc::clone(self).pass_on(agent));
    }

    async fn pass_on(self: Arc<Self>, agent: AgentOfAnotherMachine) {
        let spoke = self.runtime_state.taken_back_spoke();
        let mut told = HashSet::new();
        let mut tries = 0_u32;
        let since = tokio::time::Instant::now();
        while since.elapsed() < TELL_FOR {
            let speaks = spoke.notified();
            tokio::pin!(speaks);
            speaks.as_mut().enable();
            let (its_own, ()) = tokio::join!(
                self.tell(&agent.kernel_id, &agent.grant_id),
                self.tell_the_others(&agent, &mut told),
            );
            // It ends the grant and says so to every machine the agent works on.
            if its_own {
                if let Err(error) = self.runtime_state.taken_back_is_passed_on(&agent) {
                    tracing::warn!(%error, "could not store that a machine knows about access that was taken back; it is told again after a restart");
                }
                return;
            }
            tries = tries.saturating_add(1);
            let pause = if tries < SOON_TRIES { SOON } else { LATER };
            tokio::select! {
                () = speaks => {}
                () = tokio::time::sleep(pause) => {}
            }
        }
    }

    async fn tell_the_others(&self, agent: &AgentOfAnotherMachine, told: &mut HashSet<String>) {
        let own = self.config.snapshot().daemon_id;
        let others = self
            .kernels()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|kernel| kernel.status == GatewayKernelStatus::Online)
            .map(|kernel| kernel.kernel_id)
            .filter(|id| *id != own && *id != agent.kernel_id && !told.contains(id))
            .collect::<Vec<_>>();
        let requester = agent.requester();
        let answers =
            futures_util::future::join_all(others.iter().map(|id| self.tell(id, &requester))).await;
        told.extend(
            others
                .into_iter()
                .zip(answers)
                .filter_map(|(id, heard)| heard.then_some(id)),
        );
    }

    /// As the owner, whose word this is. True once `kernel` has answered.
    async fn tell(&self, kernel: &str, grant_id: &str) -> bool {
        let request = LocalDaemonRequest::RevokeKernelAccessGrant(RevokeKernelAccessGrantRequest {
            grant_id: Some(grant_id.into()),
        });
        let command_id = format!(
            "gw-taken-back-{}-{}",
            crate::session::unix_epoch_ms(),
            REQUEST_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        #[cfg(any(test, feature = "test-support"))]
        if let Some(stand_in) = crate::runtime::state::stand_in_kernel(kernel) {
            return stand_in.send(command_id, &request).await.is_ok();
        }
        let owner = Origin {
            grant_id: format!(
                "{OWNER_GRANT_PREFIX}{}",
                self.runtime_state.kernel_owner_user_id()
            ),
            harness: "Chariox".into(),
            background_work: None,
        };
        self.forward(kernel, &owner, &command_id, &request, REQUEST_DEADLINE)
            .await
            .is_ok()
    }
}
