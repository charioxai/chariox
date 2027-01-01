// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::runtime::command::ForwardedAgent;
use crate::runtime::state::pending_runtime_state::CardDelegate;

impl KernelRuntimeState {
    pub fn audit_access_terminal_attempt(
        &self,
        terminal: &str,
        user: &str,
        command_id: &str,
        answer: &RespondToInteractionRequest,
    ) -> Result<(), DaemonError> {
        let pending = self
            .owned
            .pending_interactions
            .write()
            .get(&answer.interaction_id)
            .cloned();
        let Some(pending) = pending.filter(|p| {
            p.session_id == answer.session_id
                && p.kernel_operation_owner.as_deref() == Some(user)
                && p.passkey_prompt.as_ref().is_some_and(|p| {
                    matches!(
                        p.kind,
                        PasskeyPromptKind::AccessGrant
                            | PasskeyPromptKind::AccessExtension
                            | PasskeyPromptKind::Sudo
                    )
                })
        }) else {
            return Ok(());
        };
        let prompt = pending.passkey_prompt.as_ref().expect("access prompt");
        self.owned.durable_state_store.append_event("kernel_access.terminal_answer", Some(command_id.into()),
            serde_json::json!({"terminal_id":terminal,"user_id":user,"connection_class":KernelConnectionClass::Terminal,
                "interaction_id":prompt.interaction_id,"choice_id":answer.choice_id,"outcome":"submitted"}))?;
        // critical_approval.passkey records verification under this same interaction id.
        Ok(())
    }

    /// Every ordinary request on this LOCAL kernel; no grant-specific session scope.
    pub fn authorize_external_request(
        &self,
        grant_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if grant_id.starts_with("sudo:") {
            return self.authorize_sudo_request(grant_id, request).map(|_| ());
        }
        if grant_id.starts_with(super::reach::REACH_PREFIX) {
            return self.authorize_reach_request(grant_id, request);
        }
        if carries_passkey(request) {
            return Err(Refusal::HumanOnly.error());
        }
        let owner = self.grant_owner(grant_id)?;
        let accepted = || self.is_accepted_grant(grant_id);
        if grant_restricted_request(grant_id, request, accepted)
            || messages_write_refusal(grant_id, request, accepted).is_some()
        {
            self.audit_human_only_denial(grant_id, &owner);
            return Err(Refusal::HumanOnly.error());
        }
        if self.person_only_for_request(request, || self.outside_card_delegate(grant_id)) {
            self.audit_human_only_denial(grant_id, &owner);
            return Err(Refusal::PersonCard.error());
        }
        Ok(())
    }

    /// Origin half of a forwarded request: the grant is live and the request
    /// shape is allowed. The interaction an answer belongs to is owned by the
    /// target kernel, which classifies it itself (`authorize_on_behalf_of_request`).
    pub fn authorize_gateway_request(
        &self,
        grant_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        self.authorize_gateway_request_for_work(grant_id, None, request)
    }

    pub fn authorize_gateway_request_for_work(
        &self,
        grant_id: &str,
        work: Option<&str>,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        self.gateway_policy_for_work(grant_id, work, request)?;
        if grant_id.starts_with(super::reach::REACH_PREFIX) {
            self.check_reach_lock(grant_id, request)?;
        }
        Ok(())
    }

    fn gateway_policy(
        &self,
        grant_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        self.gateway_policy_for_work(grant_id, None, request)
    }

    fn gateway_policy_for_work(
        &self,
        grant_id: &str,
        work: Option<&str>,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if carries_passkey(request) {
            return Err(Refusal::HumanOnly.error());
        }
        authorize_local_only_request(request)?;
        if let Some(user_id) = grant_id.strip_prefix(super::reach::OWNER_GRANT_PREFIX) {
            return if self.is_gateway_owner(user_id) {
                Ok(())
            } else {
                Err(error(
                    "only this kernel's owner uses the owner's gateway grant",
                ))
            };
        }
        if let Some(refusal) = messages_write_refusal(
            &self.forwarding_grant_id(grant_id, request),
            request,
            || {
                self.consent_of_reach_for_work(grant_id, work)
                    .acts_in_the_owners_place()
                    || self.is_accepted_grant(grant_id)
            },
        ) {
            let owner = if grant_id.starts_with(super::reach::REACH_PREFIX) {
                self.reach_for_id(grant_id)
                    .ok_or_else(|| error("reach ended: the agent's run is no longer live"))?
                    .owner_user_id
            } else if grant_id.starts_with("sudo:") {
                self.sudo_window_bound(grant_id)?.owner_user_id
            } else {
                self.grant_owner(grant_id)?
            };
            self.audit_human_only_denial(grant_id, &owner);
            return Err(refusal.error());
        }
        if grant_id.starts_with(super::reach::REACH_PREFIX) {
            self.authorize_reach_request_policy_for_work(grant_id, work, request)?;
            return self.authorize_guest_turn_reach_request_for_work(grant_id, work, request, true);
        }
        let owner = if grant_id.starts_with("sudo:") {
            self.sudo_window_bound(grant_id)?.owner_user_id
        } else {
            self.grant_owner(grant_id)?
        };
        if grant_restricted_request(grant_id, request, || self.is_accepted_grant(grant_id)) {
            self.audit_human_only_denial(grant_id, &owner);
            return Err(Refusal::HumanOnly.error());
        }
        Ok(())
    }

    /// Only a live Assistant of this owner, or one vouched for by a paired kernel.
    /// Keep the agent identity for checks and attribution at the operation itself.
    pub fn is_owner_assistant(&self, command: &crate::runtime::command::KernelCommand) -> bool {
        if !self.owner_consent(command).carries_owners_consent() {
            return false;
        }
        if command.forwarded_for_agent.is_some() {
            return command.forwarded_assistant_origin.is_some()
                && self.is_owners_own_agent(command);
        }
        self.assistant_caller(command).is_some_and(|(reach, _)| {
            reach.owner_user_id == crate::runtime::command::command_caller_user_id(command)
        })
    }

    /// What an agent does in the owner's place, its job or watched process may not do when a
    /// guest's words started it. Nor does it answer a card (`delegated_card` refuses it too). Whoever
    /// started it, it pairs nothing: the person asks an agent for that, in its turn.
    pub fn refuse_owners_rights_to_guests_work(
        &self,
        caller: &crate::runtime::command::KernelCaller,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if !self.is_background_work_for_a_guest(caller) {
            return match caller.background_work {
                Some(_) if pairs_a_device_or_kernel(request) => {
                    Err(Refusal::PairingNotAsked.error())
                }
                _ => Ok(()),
            };
        }
        if (open_to_the_owners_agents(request)
            || matches!(request, LocalDaemonRequest::ExportDebugBundle(_)))
            && super::reach::reach_need(request) != super::reach::ReachNeed::Owner
        {
            return Err(Refusal::HumanOnly.error());
        }
        if self.person_only_for_request(request, || CardDelegate::ForAGuest) {
            return Err(Refusal::PersonCard.error());
        }
        self.authorize_guest_turn_work_request(caller, request)?;
        Ok(())
    }

    /// Non-lock reach authorization checks (`HumanOnly`, `Excluded`, `PersonCard`, self-deadline,
    /// empty session_id). Must run before waiting for a locked-phone PIN unlock so forbidden
    /// requests fail immediately without prompting the owner.
    pub fn authorize_reach_request_policy(
        &self,
        id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        self.authorize_reach_request_policy_for_work(id, None, request)
    }

    pub fn authorize_reach_request_policy_for_work(
        &self,
        id: &str,
        work: Option<&str>,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        let caller = self
            .reach_for_id(id)
            .ok_or_else(|| error("reach ended: the agent's run is no longer live"))?;
        let consent = self.consent_of_reach_for_work(id, work);
        let in_the_owners_place = (open_to_the_owners_agents(request)
            || matches!(request, LocalDaemonRequest::ExportDebugBundle(_)))
            && consent.acts_in_the_owners_place();
        if !in_the_owners_place {
            if matches!(request, LocalDaemonRequest::ApproveCloudRelayLogin(_))
                && consent == crate::runtime::state::owner_consent::OwnerConsent::Guest
            {
                self.audit_human_only_denial(id, &caller.owner_user_id);
                return Err(error(consent.or_refusal().unwrap_err()));
            }
            match super::reach::reach_need(request) {
                super::reach::ReachNeed::Owner => {}
                super::reach::ReachNeed::HumanOnly | super::reach::ReachNeed::Excluded => {
                    self.audit_human_only_denial(id, &caller.owner_user_id);
                    return Err(Refusal::HumanOnly.error());
                }
            }
        }
        if pairs_a_device_or_kernel(request)
            && (work.is_some() || !self.reach_only_the_person_asked(id))
        {
            self.audit_human_only_denial(id, &caller.owner_user_id);
            return Err(Refusal::PairingNotAsked.error());
        }
        if self.person_only_for_request(request, || self.local_card_delegate_for_work(id, work)) {
            self.audit_human_only_denial(id, &caller.owner_user_id);
            return Err(Refusal::PersonCard.error());
        }
        self.authorize_guest_turn_reach_request_for_work(id, work, request, false)?;
        // A time-limit card is any of the owner's agents' to answer, except the agent's own: like
        // `SetAgentDeadline`, no agent extends itself.
        if let LocalDaemonRequest::RespondToInteraction(answer) = request {
            if super::super::agent_deadline_status::deadline_card_agent(&answer.interaction_id)
                == Some(caller.agent_id.as_str())
            {
                return Err(error(
                    "an agent does not answer its own time limit: the person or another agent does",
                ));
            }
        }
        // No session has an empty id, so the request cannot work as written.
        if matches!(
            crate::runtime::session_membership::scope::request_session_scope(request),
            Some(crate::runtime::session_membership::scope::SessionMembershipScope::SessionId(id))
                if id.trim().is_empty()
        ) {
            return Err(error(
                "this kernel request names an empty session_id; pass a session id from chariox.room.overview or ListSessions",
            ));
        }
        Ok(())
    }

    /// An owner's agent (`reach:<run>`) has the owner's authority here and, through the
    /// gateway, on the owner's other kernels: no card, passkey or /sudo, except what goes
    /// through the person (payments, secrets).
    pub fn authorize_reach_request(
        &self,
        id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        self.authorize_reach_request_policy(id, request)?;
        self.check_reach_lock(id, request)
    }

    /// The phone answers for this call alone. Recheck authority without asking
    /// the nonwaiting entry point to spend a second approval on the same action.
    pub async fn wait_and_authorize_reach(
        &self,
        id: &str,
        request: &LocalDaemonRequest,
        gateway: bool,
    ) -> Result<(), DaemonError> {
        let check = || {
            if gateway {
                self.gateway_policy(id, request)?;
            } else {
                self.authorize_reach_request_policy(id, request)?;
            }
            self.reach_for_id(id)
                .ok_or_else(|| error("reach ended: the agent's run is no longer live"))
        };
        let caller = check()?;
        if !crate::runtime::state::locked_turn::request_waits(request) {
            return Ok(());
        }
        let room = self
            .reach_agent_session_id(&caller.agent_id)
            .ok_or_else(|| error("the agent no longer has a Room"))?;
        let turn = self.active_spoken_prompt(&room, &caller.agent_id);
        let origin = if let Some(prompt) = &turn {
            self.hold_spoken_action(&room, &caller.agent_id, prompt)
                .await?
        } else {
            None
        };
        let current = check()?;
        if caller.agent_id != current.agent_id
            || caller.run_id != current.run_id
            || caller.owner_user_id != current.owner_user_id
            || self.reach_agent_session_id(&current.agent_id).as_ref() != Some(&room)
            || self.active_spoken_prompt(&room, &current.agent_id) != turn
        {
            return Err(error(
                "the agent or turn changed while waiting for the phone",
            ));
        }
        if let Some(prompt) = turn {
            self.check_spoken_action(&prompt, origin.as_deref())?;
        }
        Ok(())
    }

    fn check_reach_lock(&self, id: &str, request: &LocalDaemonRequest) -> Result<(), DaemonError> {
        let caller = self
            .reach_for_id(id)
            .ok_or_else(|| error("reach ended: the agent's run is no longer live"))?;
        self.refuse_request_while_locked(&caller.agent_id, request)
    }

    /// Who a linked-kernel directory request acts for: the owner's own grant holder, or the owner's Room agent
    /// on its live run. `None` is a caller that is neither, and the request is refused.
    pub fn account_kernel_actor(
        &self,
        command: &crate::runtime::command::KernelCommand,
    ) -> Option<String> {
        if let Some(grant_id) = command.external_grant_id() {
            // An elevated agent's request carries its sudo window's identity: the window, still bound to the
            // running turn it was authorized for, names the owner and the agent the audit records.
            if grant_id.starts_with("sudo:") {
                let window = self.sudo_window_bound(&grant_id).ok()?;
                return self
                    .is_gateway_owner(&window.owner_user_id)
                    .then_some(window.agent_id);
            }
            if grant_id.starts_with(super::reach::REACH_PREFIX) {
                let reach = self.reach_for_id(&grant_id)?;
                return self
                    .is_gateway_owner(&reach.owner_user_id)
                    .then_some(reach.agent_id);
            }
            let grant = self.access_grant_summary(&grant_id)?;
            return self
                .is_gateway_owner(&grant.owner_user_id)
                .then_some(grant.grant_id);
        }
        if let Some(reach_id) = command.reach_caller_id() {
            let reach = self.reach_for_id(&reach_id)?;
            return self
                .is_gateway_owner(&reach.owner_user_id)
                .then_some(reach.agent_id);
        }
        if command.caller.caller_kind != crate::runtime::command::KernelCallerKind::Metaagent {
            return None;
        }
        let run = command.provider_run_id.as_deref()?;
        let reach = self.reach_for_id(&format!("{}{run}", super::reach::REACH_PREFIX))?;
        (command.caller.metaagent_id.as_deref() == Some(reach.agent_id.as_str()))
            .then_some(reach.agent_id)
    }

    /// The kernel owner is the one person who forwards to the owner's other kernels without
    /// an access grant: the owner's own gateway grant on this kernel.
    pub fn is_gateway_owner(&self, user_id: &str) -> bool {
        let daemon_id = self.owned.config_projection.snapshot().daemon_id;
        self.owned
            .config_projection
            .is_kernel_owner(&daemon_id, user_id)
    }

    /// The identity a request leaves this kernel under. A text from an owner's agent inside a
    /// live /sudo window carries that window, so the other kernel knows the person approved it
    /// (row 1336). Everything else keeps the caller's own.
    pub fn forwarding_grant_id(&self, id: &str, request: &LocalDaemonRequest) -> String {
        id.strip_prefix(super::reach::REACH_PREFIX)
            .filter(|_| is_sms_send(request))
            .and_then(|run| self.sudo_for_run(run).ok())
            .map_or_else(|| id.to_owned(), |window| window.entry_id)
    }

    /// `forwarding_grant_id` of a command about to leave for `kernel`. The receipt of a text is kept
    /// there under the window it was sent under, so a status read of that command, by the same
    /// caller, asks under that window too, also after the window ended. Reading sends nothing.
    pub fn forwarding_identity(
        &self,
        id: &str,
        kernel: &str,
        command_id: &str,
        request: &LocalDaemonRequest,
    ) -> String {
        let messages = self.messages_service();
        if let LocalDaemonRequest::GetGatewayCommandStatus(status) = request {
            return messages
                .forwarded_window(&format!("{id}\n{kernel}\n{}", status.command_id))
                .unwrap_or_else(|| id.to_owned());
        }
        let identity = self.forwarding_grant_id(id, request);
        if identity != id {
            messages
                .note_forwarded_window(format!("{id}\n{kernel}\n{command_id}"), identity.clone());
        }
        identity
    }

    /// Both owner-authorized entry points keep their existing lifetime. A Room
    /// bearer alone has neither, and revocation ends access on the next use.
    pub fn gateway_origin(&self, id: &str) -> Option<crate::runtime::kernel_gateway::Origin> {
        self.sweep_kernel_access();
        let harness = if let Some(user_id) = id.strip_prefix(super::reach::OWNER_GRANT_PREFIX) {
            self.is_gateway_owner(user_id)
                .then(|| "Chariox".to_string())?
        } else if id.starts_with(super::reach::REACH_PREFIX) {
            self.reach_for_id(id)?.harness
        } else if id.starts_with("sudo:") {
            let turn = self.sudo_window_bound(id).ok()?;
            self.agent_harness_name(&turn.session_id, &turn.agent_id)
                .unwrap_or_else(|| "Chariox agent".to_string())
        } else {
            crate::runtime::kernel_gateway::harness_name(&self.access_grant_summary(id)?)
        };
        Some(crate::runtime::kernel_gateway::Origin {
            grant_id: id.to_string(),
            harness,
            background_work: None,
        })
    }

    /// Target half of a forwarded request: the same shape check as the origin,
    /// plus the target's own classification of the interaction being answered.
    /// The origin's grant is not looked up here: it lives on the origin kernel.
    pub fn authorize_on_behalf_of_request(
        &self,
        on_behalf_of: &OnBehalfOf,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        authorize_local_only_request(request)?;
        self.refuse_taken_back(on_behalf_of, request)?;
        if matches!(
            request,
            LocalDaemonRequest::RespondToInteraction(_)
                | LocalDaemonRequest::AnswerUserDomainInteraction(_)
        ) && on_behalf_of.owners_consent == Some(false)
        {
            return Err(Refusal::GuestAsked.error());
        }
        // An owner's agent: the same classification its origin applied, so a request kept
        // from agents is refused here too, whatever the origin decided.
        let kept_from_agents = on_behalf_of
            .grant_id
            .starts_with(super::reach::REACH_PREFIX)
            && matches!(
                super::reach::reach_need(request),
                super::reach::ReachNeed::HumanOnly | super::reach::ReachNeed::Excluded
            );
        let in_the_owners_place = self.sender_acts_in_the_owners_place(on_behalf_of);
        let allowed = (open_to_the_owners_agents(request)
            || matches!(request, LocalDaemonRequest::ExportDebugBundle(_)))
            && on_behalf_of
                .grant_id
                .starts_with(super::reach::REACH_PREFIX)
            && in_the_owners_place;
        let subject = format!("{}:{}", on_behalf_of.origin_kernel, on_behalf_of.grant_id);
        let accepted = || ForwardedAgent::of(on_behalf_of).is_accepted_outside_agent();
        if carries_passkey(request)
            || (!allowed
                && (grant_restricted_request(&on_behalf_of.grant_id, request, accepted)
                    || kept_from_agents))
        {
            self.audit_human_only_denial(&subject, &on_behalf_of.harness);
            if !carries_passkey(request) && on_behalf_of.owners_consent == Some(false) {
                return Err(Refusal::GuestAsked.error());
            }
            return Err(Refusal::HumanOnly.error());
        }
        // Only that kernel knows who wrote in its agent's turn.
        if pairs_a_device_or_kernel(request)
            && on_behalf_of
                .grant_id
                .starts_with(super::reach::REACH_PREFIX)
            && !on_behalf_of.person_asked
        {
            self.audit_human_only_denial(&subject, &on_behalf_of.harness);
            return Err(Refusal::PairingNotAsked.error());
        }
        if let Some(refusal) =
            messages_write_refusal(&on_behalf_of.grant_id, request, || in_the_owners_place)
        {
            self.audit_human_only_denial(&subject, &on_behalf_of.harness);
            return Err(refusal.error());
        }
        if self.person_only_for_request(request, || {
            self.card_delegate_elsewhere(
                &ForwardedAgent::of(on_behalf_of),
                on_behalf_of.is_owner_assistant(),
            )
        }) {
            self.audit_human_only_denial(&subject, &on_behalf_of.harness);
            return Err(Refusal::PersonCard.error());
        }
        let assistant_app_view_or_lock = on_behalf_of.is_owner_assistant()
            && (crate::runtime::state::agent_app_view_request(request)
                || matches!(request, LocalDaemonRequest::LockCredentialVault(_)));
        if on_behalf_of
            .grant_id
            .starts_with(super::reach::REACH_PREFIX)
            && on_behalf_of.owners_consent == Some(false)
            && !assistant_app_view_or_lock
        {
            self.audit_human_only_denial(&subject, &on_behalf_of.harness);
            return Err(Refusal::GuestAsked.error());
        }
        Ok(())
    }

    /// Sweeps ended grants, then names the grant's owner; an ended grant is an error.
    fn grant_owner(&self, grant_id: &str) -> Result<String, DaemonError> {
        self.sweep_kernel_access();
        self.owned
            .kernel_access
            .lock()
            .expect("access state poisoned")
            .grants
            .get(grant_id)
            .map(|grant| grant.summary.owner_user_id.clone())
            .ok_or_else(|| error("grant revoked or expired"))
    }

    /// A request arrived from another kernel's gateway for one of its agents. Only who
    /// and what kind, never the payload; the request does not wait for the record.
    pub fn audit_gateway_request(
        &self,
        on_behalf_of: &OnBehalfOf,
        request: &crate::local::LocalDaemonRequest,
    ) {
        if !crate::runtime::kernel_gateway::ledger::is_audited(request) {
            return;
        }
        let request_kind = crate::runtime::kernel_gateway::ledger::variant_name(request);
        let recorded = self.owned.durable_state_store.append_event_detached(
            "kernel_gateway.request",
            Some(format!(
                "{}:{}",
                on_behalf_of.origin_kernel, on_behalf_of.grant_id
            )),
            serde_json::json!({
                "origin_kernel": on_behalf_of.origin_kernel,
                "harness": on_behalf_of.harness,
                "request": request_kind,
            }),
        );
        if let Err(error) = recorded {
            crate::logging::error_with_fields(
                "kernel_gateway",
                "gateway request audit could not be queued",
                serde_json::json!({"error": error.to_string()}),
            );
        }
    }

    /// A state-changing request this kernel's agent sent to another kernel.
    pub fn audit_gateway_forward(
        &self,
        grant_id: &str,
        kernel: &str,
        request_kind: &str,
        outcome: &str,
        latency_ms: u64,
    ) {
        let _ = self.owned.durable_state_store.append_event(
            "kernel_access.forward",
            Some(grant_id.to_string()),
            serde_json::json!({
                "kernel": kernel,
                "request": request_kind,
                "outcome": outcome,
                "latency_ms": latency_ms,
            }),
        );
    }

    fn audit_human_only_denial(&self, subject: &str, owner: &str) {
        let mut state = self
            .owned
            .kernel_access
            .lock()
            .expect("access state poisoned");
        let now = Instant::now();
        if state
            .last_denial
            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(60))
        {
            let _ = self.owned.durable_state_store.append_event("kernel_access.denied", Some(subject.into()),
                serde_json::json!({ "owner_user_id": owner, "suppressed": state.suppressed_denials }));
            state.last_denial = Some(now);
            state.suppressed_denials = 0;
        } else {
            state.suppressed_denials += 1;
        }
    }

    // An external agent's grant answers the person's cards on their behalf. Secret entry,
    // Vault unlock, passkeys and payments keep the terminal boundary for every choice,
    // including refusal, without exposing interaction metadata. A pending decision that
    // cannot be classified is refused.
    pub fn interaction_person_only(&self, answer: &RespondToInteractionRequest) -> bool {
        self.card_person_only(
            &answer.session_id,
            &answer.interaction_id,
            &CardDelegate::Ordinary,
        )
    }

    /// Whether an owner's agent driving a Room through reach must leave `answer` to the person.
    pub fn reach_answer_person_only(&self, answer: &RespondToInteractionRequest) -> bool {
        self.reach_answer_person_only_for(answer, None)
    }

    pub fn reach_answer_person_only_for(
        &self,
        answer: &RespondToInteractionRequest,
        reach: Option<&str>,
    ) -> bool {
        crate::runtime::state::messages_runtime::is_sms_send_preview_interaction_id(
            &answer.interaction_id,
        ) || self.card_person_only(
            &answer.session_id,
            &answer.interaction_id,
            &reach
                .map(|id| self.local_card_delegate(id))
                .unwrap_or_default(),
        )
    }

    /// Whether `request` answers a card only the person answers: a Room's card, or one outside
    /// any Room by the same rule.
    pub fn answers_a_person_only_card(&self, request: &LocalDaemonRequest) -> bool {
        self.person_only_for_request(request, CardDelegate::default)
    }

    fn person_only_for_request<'a>(
        &self,
        request: &LocalDaemonRequest,
        delegate: impl FnOnce() -> CardDelegate<'a>,
    ) -> bool {
        match request {
            LocalDaemonRequest::RespondToInteraction(answer) => {
                self.card_person_only(&answer.session_id, &answer.interaction_id, &delegate())
            }
            LocalDaemonRequest::AnswerUserDomainInteraction(answer) => {
                self.card_person_only("", &answer.interaction_id, &delegate())
            }
            _ => false,
        }
    }

    fn card_person_only(
        &self,
        session_id: &str,
        interaction_id: &str,
        delegate: &CardDelegate<'_>,
    ) -> bool {
        let pending = self
            .owned
            .pending_interactions
            .write()
            .get(interaction_id)
            .cloned();
        let Some(pending) = pending else { return false };
        let interaction = pending
            .kernel_wide_interaction
            .clone()
            .or_else(|| pending.user_domain_interaction.clone())
            .or_else(|| {
                self.owned
                    .session_store
                    .get_session(session_id)
                    .ok()?
                    .active_interactions()
                    .iter()
                    .find(|interaction| interaction.id() == interaction_id)
                    .cloned()
            });
        interaction
            .is_none_or(|interaction| pending.person_only_for(&interaction, delegate).is_some())
    }
}

fn protected_config(path: &str) -> bool {
    let path = path.trim().to_ascii_lowercase();
    [
        "kernel_access",
        "credential_vault",
        "relay",
        "secret_link",
    ]
    .iter()
    .any(|prefix| path == *prefix || path.starts_with(&format!("{prefix}.")))
        // Acquiring machines without asking spends the owner's money: only the owner turns it on and
        // sets its daily budget (row 405).
        || path == "agents"
        || path.starts_with("agents.offload_")
}

fn carries_passkey(request: &LocalDaemonRequest) -> bool {
    match request {
        LocalDaemonRequest::RespondToInteraction(answer) => answer.passkey.is_some(),
        LocalDaemonRequest::AnswerUserDomainInteraction(answer) => answer.passkey.is_some(),
        _ => false,
    }
}

pub fn is_messages_set_rules(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::SetRules { .. },
        })
    )
}

/// Whether `request` sends a text.
pub fn is_sms_send(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::Send { .. }
        })
    )
}

/// The owner's rules, which their agents and an outside agent they accepted may set for them, and
/// a proposal, which is a local Room agent's own card (row 1336).
fn is_messages_rule_write(request: &LocalDaemonRequest) -> bool {
    is_agent_messages_write(request) && !is_sms_send(request)
}

/// Why a Messages write forwarded under `grant_id` is refused, if it is. A text itself is decided
/// by the kernel with the phone, from the person's switch there (row 1628).
fn messages_write_refusal(
    grant_id: &str,
    request: &LocalDaemonRequest,
    sets_rules_for_the_owner: impl FnOnce() -> bool,
) -> Option<Refusal> {
    if is_messages_set_rules(request) && sets_rules_for_the_owner() {
        return None;
    }
    if grant_id.starts_with(super::reach::OWNER_GRANT_PREFIX) {
        return None;
    }
    is_messages_rule_write(request).then_some(Refusal::HumanOnly)
}

/// Messages requests that act rather than read: sending a text, proposing one, and changing the
/// standing-send rules. From an agent they never run as the person's own (row 1336).
pub fn is_agent_messages_write(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::Messages(crate::local::MessagesRequest {
            command: crate::local::MessagesCommand::Send { .. }
                | crate::local::MessagesCommand::SetRules { .. }
                | crate::local::MessagesCommand::ProposeAgentReply { .. }
        })
    )
}

/// Requests the person's switches for agents decide: a change of a switch itself, the camera, which
/// the Camera App's switches cover too, Location with its own switch for agents, and App account /
/// sign-in control requests covered by the App's switches. From an agent they never run as the
/// person's own.
pub fn is_decided_by_agent_switches(request: &LocalDaemonRequest) -> bool {
    is_camera_request(request)
        || matches!(
            request,
            LocalDaemonRequest::SetAppAgentRule(_)
                | LocalDaemonRequest::StartAppOAuth(_)
                | LocalDaemonRequest::GetAppOAuthStatus(_)
                | LocalDaemonRequest::CancelAppOAuth(_)
                | LocalDaemonRequest::ListAppAccounts(_)
                | LocalDaemonRequest::GrantAppAccount(_)
                | LocalDaemonRequest::RevokeAppAccount(_)
                | LocalDaemonRequest::Device(crate::local::DeviceRequest {
                    command: crate::local::DeviceCommand::Location(_),
                })
        )
}

fn is_camera_request(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Camera(_),
        })
    )
}

/// `restricted_request` for the caller behind `grant_id`, with what an outside agent the owner
/// accepted may do of it (row 2776). Signing the device or an account on a slice in or out is open to
/// whoever acts for the owner: their own agents (`reach:`, `sudo:`) and an accepted outside agent.
/// Exporting a debug bundle (row 2782) is open only to the owner (`owner:`) and the owner's own
/// Room agents (`reach:`), never to accepted outside agents. Anyone else is refused here, before
/// dispatch, so that no answer tells which slice exists.
fn grant_restricted_request(
    grant_id: &str,
    request: &LocalDaemonRequest,
    accepted: impl FnOnce() -> bool,
) -> bool {
    let owners_agent =
        grant_id.starts_with(super::reach::REACH_PREFIX) || grant_id.starts_with("sudo:");
    let owners_gateway = grant_id.starts_with(super::reach::OWNER_GRANT_PREFIX);
    let owners_reach_or_owner = grant_id.starts_with(super::reach::REACH_PREFIX) || owners_gateway;
    if !owners_reach_or_owner && matches!(request, LocalDaemonRequest::ExportDebugBundle(_)) {
        return true;
    }
    if restricted_request(request) {
        return !(open_to_accepted_outside_agents(request) && accepted());
    }
    (changes_cloud_identity(request) || (signs_in_on_a_slice(request) && !owners_gateway))
        && !owners_agent
        && !accepted()
}

fn signs_in_on_a_slice(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::StartSliceProviderLogin(_)
            | LocalDaemonRequest::ImportSliceProviderAuth(_)
            | LocalDaemonRequest::RemoveSliceProviderAuth(_)
    )
}

fn changes_cloud_identity(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::StartCloudRelayLogin(_)
            | LocalDaemonRequest::PollCloudRelayLogin(_)
            | LocalDaemonRequest::LogoutCloudRelay(_)
            | LocalDaemonRequest::ConnectCloudRelay(_)
    )
}

/// Request shapes no grant holder or agent sends, locally or through the gateway: Vault
/// unlock/secrets, passkeys, external-agent admission, pairing/relay-token issuance, and
/// spend/protected configuration. Signing in or out is refused on top of this to a caller that does
/// not act for the owner (`grant_restricted_request`); approving a sign-in stays in the person's
/// browser session. It reads no state, so the origin, target, reach, and sudo paths share it.
pub fn restricted_request(request: &LocalDaemonRequest) -> bool {
    carries_passkey(request)
        || matches!(
            request,
            LocalDaemonRequest::RequestKernelAccess(_)
            | LocalDaemonRequest::GetKernelAccessStatus(_)
            | LocalDaemonRequest::CoverKernelAccessProcess(_)
            | LocalDaemonRequest::CoverKernelAccessJob(_)
                | LocalDaemonRequest::ManageCredentialVault(_)
                | LocalDaemonRequest::OwnerVault(_)
                | LocalDaemonRequest::SetProjectEnvironmentSecret(_)
                | LocalDaemonRequest::UnlockCredentialVault(_)
                | LocalDaemonRequest::CreateCredentialVault(_)
                | LocalDaemonRequest::SealCredentialVaultKey(_)
                | LocalDaemonRequest::Device(crate::local::DeviceRequest {
                    command: crate::local::DeviceCommand::Lock(
                        crate::local::LockCommand::Unlock { .. }
                            | crate::local::LockCommand::SetPin { .. }
                            | crate::local::LockCommand::ClearPin { .. }
                    )
                        | crate::local::DeviceCommand::Location(
                            crate::local::LocationCommand::SetEnabled { .. }
                            | crate::local::LocationCommand::SetAgents { .. }
                        )
                        | crate::local::DeviceCommand::SignIns(_)
                })
                | LocalDaemonRequest::SetCredentialVaultUnlockAtStart(_)
                // The person's own answer about an App, like the card it stands in for (`app_agent_prompt`).
                | LocalDaemonRequest::SetAppAgentPermission(_)
                // Single-entry credential fetches can carry literal injection headers; listing
                // returns metadata only (and external_response redacts literal headers/keys).
                | LocalDaemonRequest::GetCredential(_)
                // Registry reads and imports return literal env/header credentials.
                | LocalDaemonRequest::GetMcpServer(_)
                | LocalDaemonRequest::ListMcpServers(_)
                | LocalDaemonRequest::ImportMcpServers(_)
                | LocalDaemonRequest::ApproveCloudRelayLogin(_)
                // These expose remote admission credentials or connect to another kernel.
                | LocalDaemonRequest::CreatePairingInvite(_)
                | LocalDaemonRequest::JoinPairingInvite(_)
                | LocalDaemonRequest::CreateTerminalPairingLink(_)
                | LocalDaemonRequest::JoinTerminalPairingLink(_)
                | LocalDaemonRequest::JoinKernelLink(_)
                | LocalDaemonRequest::RecordPairedClient(_)
                | LocalDaemonRequest::ConfigureRelayIssuer(_)
                | LocalDaemonRequest::IssueRelayClientToken(_)
                | LocalDaemonRequest::JoinSessionInvite(_)
                | LocalDaemonRequest::ConfigureRelay(_)
                | LocalDaemonRequest::IssueCloudRelayClientToken(_)
                | LocalDaemonRequest::ResolveKernelClientConnection(_)
        )
        || matches!(request, LocalDaemonRequest::SetUserConfigValue(config)
            if protected_config(&config.path))
        || matches!(request, LocalDaemonRequest::UnsetUserConfigValue(config)
            if protected_config(&config.path))
}

/// What is otherwise the person's own and their agents do for them, except on a guest's words (row
/// 2823). The handler still enforces the same ownership and device constraints as for the person.
pub fn open_to_the_owners_agents(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Location(
                crate::local::LocationCommand::SetEnabled { .. }
                    | crate::local::LocationCommand::SetAgents { .. }
            ),
        }) | LocalDaemonRequest::SetAppAgentPermission(_)
            | LocalDaemonRequest::SetProjectEnvironmentSecret(
                crate::local::SetProjectEnvironmentSecretRequest {
                    source: crate::local::ProjectEnvironmentSecretSource::VaultEntry(_),
                    ..
                }
            )
    ) || lets_someone_in(request)
}

/// Gives another device, kernel or sign-in access to what is the owner's. The owner's own agents do
/// that for them; an outside agent does not.
fn lets_someone_in(request: &LocalDaemonRequest) -> bool {
    matches!(request, LocalDaemonRequest::ApproveCloudRelayLogin(_))
        || pairs_a_device_or_kernel(request)
}

/// Makes a pairing link or joins with one. The owner's own agents do that only when nobody but the
/// person asked for it in their turn (`reach_only_the_person_asked`): an outside agent's wish does
/// not come in through them.
pub fn pairs_a_device_or_kernel(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::CreatePairingInvite(_)
            | LocalDaemonRequest::JoinPairingInvite(_)
            | LocalDaemonRequest::CreateTerminalPairingLink(_)
            | LocalDaemonRequest::JoinTerminalPairingLink(_)
            | LocalDaemonRequest::JoinKernelLink(_)
            | LocalDaemonRequest::RecordPairedClient(_)
    )
}

#[cfg(any(test, feature = "test-support"))]
#[test]
fn owner_vault_is_not_a_kernel_access_operation() {
    assert!(restricted_request(&LocalDaemonRequest::OwnerVault(
        crate::local::OwnerVaultRequest::Reveal { id: "entry".into() }
    )));
}

#[cfg(any(test, feature = "test-support"))]
#[test]
fn provider_updates_need_only_the_owners_authority() {
    let requests: [LocalDaemonRequest; 3] = [
        serde_json::from_value(serde_json::json!({ "ListComponentUpdates": { "check_now": true } }))
            .unwrap(),
        serde_json::from_value(serde_json::json!({
            "SkipComponentUpdate": { "install_id": "install-1", "expected_available_version": "1.0.0" }
        }))
        .unwrap(),
        serde_json::from_value(serde_json::json!({
            "ApplyComponentUpdate": { "install_id": "install-1", "expected_available_version": "1.0.0" }
        }))
        .unwrap(),
    ];
    for request in requests {
        assert!(
            !restricted_request(&request),
            "an approved external agent is refused {request:?}"
        );
        assert!(
            !crate::runtime::state::sudo_request_forbidden(&request),
            "an agent is refused {request:?} through chariox_kernel_request"
        );
        assert_eq!(
            super::reach::reach_need(&request),
            super::reach::ReachNeed::Owner,
            "the owner's agent is refused {request:?}"
        );
    }
}

/// What is otherwise the person's own and an outside agent does for the owner who accepted it (row
/// 2776): their rules for messages, their microphone and voice, their phone, their notes and App
/// views, and what their own agents do in their place. It lets nobody else in: that is as
/// accepting an outside agent, which only the owner does.
pub fn open_to_accepted_outside_agents(request: &LocalDaemonRequest) -> bool {
    (open_to_the_owners_agents(request) && !lets_someone_in(request))
        || crate::runtime::state::agent_app_view_request(request)
        || is_messages_set_rules(request)
        || matches!(
            request,
            LocalDaemonRequest::Notes(_)
                | LocalDaemonRequest::Dictation(_)
                | LocalDaemonRequest::Voice(_)
                | LocalDaemonRequest::VoiceConversation(_)
                | LocalDaemonRequest::Call(_)
        )
}

/// Requests of an outside agent that go on after the answer or wait for the person. They end when
/// the owner takes the acceptance back, also on another machine of the owner: the kernel that gave
/// the grant tells it (`requester_watch`).
pub fn ends_with_the_acceptance(request: &LocalDaemonRequest) -> bool {
    use crate::local::{
        BluetoothCommand, CallCommand, DeviceCommand, DeviceRequest, LocationCommand,
        VoiceConversationCommand,
    };
    match request {
        LocalDaemonRequest::VoiceConversation(talk) => matches!(
            talk.command,
            VoiceConversationCommand::Start { .. } | VoiceConversationCommand::ReadAloud { .. }
        ),
        LocalDaemonRequest::Call(call) => {
            matches!(call.command, CallCommand::AttachAudio { .. })
                || puts_the_call_agent_on(&call.command)
        }
        LocalDaemonRequest::Device(DeviceRequest {
            command:
                DeviceCommand::Bluetooth(BluetoothCommand::Pair { .. })
                | DeviceCommand::Location(LocationCommand::Start { .. }),
        })
        | LocalDaemonRequest::CallUserAppView(_) => true,
        _ => false,
    }
}

/// Whether the phone's call agent speaks on the call that `command` leaves behind.
pub fn puts_the_call_agent_on(command: &crate::local::CallCommand) -> bool {
    use crate::local::{CallCommand, CallHandlerChoice};
    matches!(
        command,
        CallCommand::RequestCall { .. }
            | CallCommand::HandToAgent { .. }
            | CallCommand::Place {
                handler: CallHandlerChoice::Agent { .. },
                ..
            }
            | CallCommand::Answer {
                handler: CallHandlerChoice::Agent { .. },
                ..
            }
    )
}

/// These operations must run on the kernel that holds their authority.
fn authorize_local_only_request(request: &LocalDaemonRequest) -> Result<(), DaemonError> {
    match request {
        LocalDaemonRequest::CloudAccountKernels(_) => Err(Refusal::LocalOnly.error()),
        LocalDaemonRequest::RunCommand(command)
            if matches!(command.operation, crate::local::RunCommandOperation::ExecPlace { .. }) =>
        {
            Err(crate::room_exec::error(
                "exec_place_not_here",
                "a held launch is placed by the kernel that holds it: send exec_place to that kernel's own socket",
            ))
        }
        _ => Ok(()),
    }
}
