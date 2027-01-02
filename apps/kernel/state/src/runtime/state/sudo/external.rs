//! Grant holders request authorization; only the host terminal can supply it.
use super::*;
use crate::runtime::command::ForwardedAgent;
use crate::runtime::kernel_access::{RemoteRequester, REMOTE_REQUESTER_LEASE};

impl KernelRuntimeState {
    pub async fn request_kernel_sudo(
        &self,
        grant_id: &str,
        request: RequestKernelSudoRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.authorize_external_request(
            grant_id,
            &LocalDaemonRequest::RequestKernelSudo(request.clone()),
        )?;
        let session_id = self
            .owned
            .agent_store
            .get_agent(&request.agent_id)?
            .session_id()
            .to_owned();
        let grant = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .grants
            .get(grant_id)
            .cloned()
            .ok_or_else(|| error("grant revoked or expired"))?;
        let owner = grant.summary.owner_user_id.clone();
        self.raise_sudo_request(session_id, request, &owner, grant.summary)
            .await
    }

    /// Raises the popup for `request` on the named agent's session. A private source
    /// attachment uses ordinary prompt admission. It does not represent a terminal and
    /// is removed on success, refusal or drop.
    async fn raise_sudo_request(
        &self,
        session_id: String,
        request: RequestKernelSudoRequest,
        owner: &str,
        requester: KernelAccessGrant,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        if request.prompt.trim().is_empty() {
            return Err(error("sudo request needs a prompt"));
        }
        let attachment = self.attach_external_sudo_source(&session_id, owner)?;
        let _attachment = ExternalSudoAttachment {
            state: self.clone(),
            id: attachment.id().into(),
        };
        self.submit_sudo_entry(
            SubmitPromptRequest {
                session_id,
                attachment_id: attachment.id().into(),
                target_agent_id: Some(request.agent_id.clone()),
                prompt: request.prompt.clone(),
                attachments: vec![],
            },
            &request.prompt,
            owner,
            "",
            Some(requester),
        )
        .await?;
        Ok(LocalDaemonResponse::KernelSudoRequested {
            agent_id: request.agent_id,
        })
    }

    /// A sudo request another kernel's gateway forwarded for its agent. Same window
    /// and binding as a local request; only who asked differs, and the origin kernel
    /// (not a local grant) keeps the requester alive until it reports its grant ended.
    pub async fn request_remote_kernel_sudo(
        &self,
        on_behalf_of: &OnBehalfOf,
        request: RequestKernelSudoRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let session_id = self
            .owned
            .agent_store
            .get_agent(&request.agent_id)?
            .session_id()
            .to_owned();
        let owner = self.owned.config_projection.local_owner_user_id();
        let requester = remote_requester_grant(on_behalf_of, &owner);
        self.keep_remote_requester(on_behalf_of);
        self.raise_sudo_request(session_id, request, &owner, requester)
            .await
    }

    /// Keeps what `on_behalf_of` began here until its kernel says that the grant ended. After
    /// `REMOTE_REQUESTER_LEASE` without a word from it see `sweep_silent_machines`.
    pub fn keep_remote_requester(&self, on_behalf_of: &OnBehalfOf) {
        let requester = on_behalf_of.requester();
        let mut state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        // The owner took it back while this request was on its way in.
        if state.taken_back.contains_key(&requester) {
            return;
        }
        let remote = RemoteRequester {
            origin_name: on_behalf_of
                .origin_name
                .clone()
                .unwrap_or_else(|| on_behalf_of.origin_kernel.clone()),
            harness: on_behalf_of.harness.clone(),
            lease_until: std::time::Instant::now() + REMOTE_REQUESTER_LEASE,
            accepted: ForwardedAgent::of(on_behalf_of).is_accepted_outside_agent(),
            silent: false,
        };
        let before = state
            .remote_requesters
            .insert(requester.clone(), remote.clone());
        // Under the lock, so that the records keep the order in which this changed.
        match (
            before.is_some_and(|before| before.accepted),
            remote.accepted,
        ) {
            (false, true) => self.record_known(&requester, &remote),
            (true, false) => self.record_forgotten(&requester),
            _ => {}
        }
    }

    pub fn renew_remote_kernel_sudo(&self, on_behalf_of: &OnBehalfOf) -> bool {
        // What the silence before this word ended does not come back.
        self.sweep_sudo();
        let now = std::time::Instant::now();
        self.sweep_silent_machines(now);
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .remote_requesters
            .get_mut(&on_behalf_of.requester())
            .map(|remote| {
                remote.lease_until = now + REMOTE_REQUESTER_LEASE;
                remote.silent = false;
            })
            .is_some()
    }

    /// The origin kernel's grant ended: its pending requests and running windows end
    /// here through the same sweep a local grant's end takes, and what else it has running here too.
    pub fn end_remote_kernel_sudo(&self, on_behalf_of: &OnBehalfOf) -> usize {
        let requester = on_behalf_of.requester();
        let ended = {
            let mut state = self
                .owned
                .kernel_access
                .lock()
                .expect("access state poisoned");
            let ended = state.remote_requesters.remove(&requester);
            if ended.as_ref().is_some_and(|remote| remote.accepted) {
                self.record_forgotten(&requester);
            }
            ended.is_some()
        };
        self.sweep_sudo();
        self.end_work_of_grant(&requester);
        usize::from(ended)
    }

    pub async fn submit_external_sudo_prompt(
        &self,
        grant_id: &str,
        request: SubmitPromptRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.authorize_external_request(
            grant_id,
            &LocalDaemonRequest::SubmitPrompt(request.clone()),
        )?;
        let grant = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .grants
            .get(grant_id)
            .map(|grant| grant.summary.clone())
            .ok_or_else(|| error("grant revoked or expired"))?;
        let owner = grant.owner_user_id.clone();
        let prompt = policy::parse_sudo_prompt(&request.prompt)
            .unwrap_or_default()
            .to_owned();
        self.submit_sudo_entry(request, &prompt, &owner, "", Some(grant))
            .await
    }

    pub fn attach_external_sudo_source(
        &self,
        session_id: &str,
        owner: &str,
    ) -> Result<crate::attachment::RuntimeAttachment, DaemonError> {
        // Attach ordinarily reopens ended sessions. External requests must never
        // do that: check status and host ownership under the same writer used
        // by attach, so session teardown cannot race this check.
        let mut sessions = self.owned.session_store.write();
        let session = sessions.get_session(session_id)?;
        if session.status() == SessionStatus::Ended {
            return Err(error("session has ended"));
        }
        if !self
            .owned
            .acts_for_owner_in(session.owner_user_id(), owner, session.owner_user_id())
        {
            return Err(super::entry::not_session_host(session.owner_user_id()));
        }
        // A room made before enrollment knows its owner by the name it stored.
        let owner = self
            .owned
            .room_member_user_id_in(session.owner_user_id(), owner);
        self.owned.attachment_store.attach(
            &mut sessions,
            crate::attachment::AttachRequest::for_user(
                session_id,
                format!("external-sudo:{:016x}", rand::random::<u64>()),
                crate::attachment::ClientCapabilityLevel::AutomationOnly,
                owner,
            ),
        )
    }

    pub fn sudo_entry_pending(&self, session_id: &str, entry_id: &str) -> bool {
        self.owned
            .sudo_turns
            .lock()
            .expect("access state poisoned")
            .get(entry_id)
            .is_some_and(|turn| turn.session_id == session_id && turn.prompt_id.is_none())
    }

    pub async fn answer_sudo_entry_from_terminal(
        &self,
        owner: &str,
        terminal: &str,
        answer: &RespondToInteractionRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let authorization = self
            .authorize_critical_approval(
                &answer.session_id,
                &answer.interaction_id,
                &answer.choice_id,
                Some(owner),
                answer.passkey.as_ref(),
                answer.passkey_remember_minutes,
                Some(KernelConnectionClass::Terminal),
            )
            .await?;
        let outcome = self
            .owned
            .resolve_runtime_interaction_authorized(
                &answer.session_id,
                &answer.interaction_id,
                &answer.choice_id,
                answer.custom_reply.as_deref(),
                Some(owner),
                authorization.verified,
                Some(terminal),
                false,
                true,
                self.interaction_answerer.as_ref(),
            )
            .map_err(|error| {
                self.owned.closed_interaction_error(
                    &answer.session_id,
                    &answer.interaction_id,
                    error,
                )
            })?;
        Ok(LocalDaemonResponse::InteractionResponded {
            interaction_id: answer.interaction_id.clone(),
            choice_id: answer.choice_id.clone(),
            outcome,
        })
    }
}

struct ExternalSudoAttachment {
    state: KernelRuntimeState,
    id: String,
}
impl Drop for ExternalSudoAttachment {
    fn drop(&mut self) {
        let detached = self
            .state
            .owned
            .attachment_store
            .detach(&mut self.state.owned.session_store.write(), &self.id);
        if let Ok(attachment) = detached {
            let _ = self.state.owned.session_snapshot(attachment.session_id());
        }
    }
}

/// The requester a sudo entry carries for a request from another kernel: no OS
/// process here, so the holder facts are empty and the id names origin and grant.
fn remote_requester_grant(on_behalf_of: &OnBehalfOf, owner: &str) -> KernelAccessGrant {
    KernelAccessGrant {
        covered: Vec::new(),
        covered_jobs: Vec::new(),
        grant_id: on_behalf_of.requester(),
        owner_user_id: owner.into(),
        holder_pid: 0,
        holder_executable: on_behalf_of.harness.clone(),
        holder_harness: None,
        term: KernelAccessTerm::UntilHolderExits,
        expires_at_ms: None,
        durable_identity_id: None,
    }
}

pub fn remote_requester_projection(remote: &RemoteRequester) -> KernelAccessRequester {
    let harness = remote.harness.to_ascii_lowercase();
    KernelAccessRequester {
        executable: remote.harness.clone(),
        pid: 0,
        process_start_id: "0".into(),
        process_exec_version: 0,
        provider_harness: crate::provider::PROVIDER_IDS
            .iter()
            .find(|id| harness.contains(**id))
            .map(|id| (*id).to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_requester_projection_matches_every_registered_provider() {
        for id in crate::provider::PROVIDER_IDS {
            let remote = RemoteRequester {
                origin_name: "peer".into(),
                harness: format!("Remote {}", id.to_ascii_uppercase()),
                lease_until: std::time::Instant::now() + REMOTE_REQUESTER_LEASE,
                accepted: false,
                silent: false,
            };
            assert_eq!(
                remote_requester_projection(&remote)
                    .provider_harness
                    .as_deref(),
                Some(id)
            );
        }
        let unknown = RemoteRequester {
            origin_name: "peer".into(),
            harness: "vim".into(),
            lease_until: std::time::Instant::now() + REMOTE_REQUESTER_LEASE,
            accepted: false,
            silent: false,
        };
        assert_eq!(remote_requester_projection(&unknown).provider_harness, None);
    }
}
