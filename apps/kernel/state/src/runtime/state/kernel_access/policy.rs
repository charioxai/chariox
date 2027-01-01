// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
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
        if grant_restricted_request(grant_id, request)
            || is_messages_rule_write(request)
            || is_external_slice_auth_request(grant_id, request)
        {
            self.audit_human_only_denial(grant_id, &owner);
            return Err(Refusal::HumanOnly.error());
        }
        if self.answers_a_person_only_card(request) {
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
        self.gateway_policy(grant_id, request)?;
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
        if carries_passkey(request) {
            return Err(Refusal::HumanOnly.error());
        }
        authorize_local_only_request(request)?;
        // The guest was let into a Room of this kernel, not onto another one.
        if self
            .reach_for_id(grant_id)
            .is_some_and(|caller| caller.guest.is_some())
        {
            return Err(Refusal::GuestsTurn.error());
        }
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
            || self.reach_is_assistant(grant_id),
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
            return self.authorize_reach_request_policy(grant_id, request);
        }
        let owner = if grant_id.starts_with("sudo:") {
            self.sudo_window_bound(grant_id)?.owner_user_id
        } else {
            self.grant_owner(grant_id)?
        };
        if grant_restricted_request(grant_id, request)
            || is_external_slice_auth_request(grant_id, request)
        {
            self.audit_human_only_denial(grant_id, &owner);
            return Err(Refusal::HumanOnly.error());
        }
        Ok(())
    }

    /// Only a live Assistant of this owner, or one vouched for by a paired kernel.
    /// Keep the agent identity for checks and attribution at the operation itself.
    pub fn is_owner_assistant(&self, command: &crate::runtime::command::KernelCommand) -> bool {
        if command.forwarded_for_agent.is_some() {
            return command.forwarded_assistant_origin.is_some()
                && self.is_owners_own_agent(command);
        }
        self.assistant_caller(command).is_some_and(|(reach, _)| {
            reach.owner_user_id == crate::runtime::command::command_caller_user_id(command)
        })
    }

    /// Non-lock reach authorization checks (`HumanOnly`, `Excluded`, `PersonCard`, self-deadline,
    /// empty session_id). Must run before waiting for a locked-phone PIN unlock so forbidden
    /// requests fail immediately without prompting the owner.
    pub fn authorize_reach_request_policy(
        &self,
        id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        let caller = self
            .reach_for_id(id)
            .ok_or_else(|| error("reach ended: the agent's run is no longer live"))?;
        let assistant_allowed = assistant_allowed_request(request) && self.reach_is_assistant(id);
        if !assistant_allowed {
            match super::reach::reach_need(request) {
                super::reach::ReachNeed::Owner => {}
                super::reach::ReachNeed::HumanOnly | super::reach::ReachNeed::Excluded => {
                    self.audit_human_only_denial(id, &caller.owner_user_id);
                    return Err(Refusal::HumanOnly.error());
                }
            }
        }
        // Row 2782: owner agents may export redacted debug bundles, with the guest check in front.
        if matches!(request, LocalDaemonRequest::ExportDebugBundle(_))
            && !self.reach_agent_acts_without_guest(&caller.agent_id)
        {
            self.audit_human_only_denial(id, &caller.owner_user_id);
            return Err(Refusal::HumanOnly.error());
        }
        if self.person_only_for_request(request, || self.local_card_delegate(id)) {
            self.audit_human_only_denial(id, &caller.owner_user_id);
            return Err(Refusal::PersonCard.error());
        }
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
        self.keep_to_the_guests_room(&caller.room_id, caller.guest.as_ref(), request)
    }

    /// Row 3317: while a guest's words are in the turn, a request stays in the Room the guest was let into. This is one
    /// rule for every request: only what names that Room passes, and there the usual checks of a guest's own client
    /// decide, because the request then carries the guest's name (`act_as_owner_agent`).
    pub fn keep_to_the_guests_room(
        &self,
        room_id: &str,
        guest: Option<&crate::session::TurnGuest>,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        use crate::runtime::session_membership::scope::{
            request_session_scope, room_client_request, SessionMembershipScope as Scope,
        };
        let Some(guest) = guest else {
            return Ok(());
        };
        let let_in = guest.user_id().is_some_and(|user| {
            let room = self.owned.session_store.get_session(room_id);
            room.is_ok_and(|room| room.has_member(user))
        });
        let here = |id: &str| id == room_id;
        let resolved = |reference: &str, workspace: Option<&str>| {
            let rooms = self.owned.session_store.read();
            rooms
                .resolve_session_ref(reference, workspace)
                .is_ok_and(|room| here(room.id()))
        };
        // The clock and the catalogs that every client in a Room reads.
        let about_no_room = |request: &LocalDaemonRequest| {
            room_client_request(request)
                && !matches!(
                    request,
                    LocalDaemonRequest::ForkAgent(_)
                        | LocalDaemonRequest::UndoTurn(_)
                        | LocalDaemonRequest::JoinSessionInvite(_)
                        | LocalDaemonRequest::JoinTerminalPairingLink(_)
                        | LocalDaemonRequest::GetRoomListSnapshot(_)
                        | LocalDaemonRequest::ListRoomListSessions(_)
                )
        };
        let stays = match request_session_scope(request) {
            Some(Scope::SessionId(id)) => here(&id),
            Some(Scope::SessionIds(ids)) => !ids.is_empty() && ids.iter().all(|id| here(id)),
            Some(
                Scope::SessionRef {
                    session_ref,
                    workspace_id,
                }
                | Scope::DeleteSessionRef {
                    session_ref,
                    workspace_id,
                },
            ) => resolved(&session_ref, workspace_id.as_deref()),
            Some(Scope::AttachmentId(id)) => self
                .owned
                .attachment_store
                .get_attachment(&id)
                .is_ok_and(|client| here(client.session_id())),
            Some(Scope::AllSessions) => false,
            None => match request {
                LocalDaemonRequest::ForkAgent(fork) => here(&fork.session_id),
                LocalDaemonRequest::UndoTurn(undo) => here(&undo.session_id),
                request if about_no_room(request) => return Ok(()),
                _ => false,
            },
        };
        if let_in && stays {
            Ok(())
        } else {
            Err(Refusal::GuestsTurn.error())
        }
    }

    fn reach_agent_acts_without_guest(&self, agent_id: &str) -> bool {
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return false;
        };
        let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
            return false;
        };
        !self.sends_for_a_guest(&session, &agent)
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
        // An owner's agent: the same classification its origin applied, so a request kept
        // from agents is refused here too, whatever the origin decided.
        let kept_from_agents = on_behalf_of
            .grant_id
            .starts_with(super::reach::REACH_PREFIX)
            && matches!(
                super::reach::reach_need(request),
                super::reach::ReachNeed::HumanOnly | super::reach::ReachNeed::Excluded
            );
        let assistant_allowed =
            on_behalf_of.is_owner_assistant() && assistant_allowed_request(request);
        let subject = format!("{}:{}", on_behalf_of.origin_kernel, on_behalf_of.grant_id);
        if carries_passkey(request)
            || is_external_slice_auth_request(&on_behalf_of.grant_id, request)
            || (!assistant_allowed
                && (grant_restricted_request(&on_behalf_of.grant_id, request) || kept_from_agents))
        {
            self.audit_human_only_denial(&subject, &on_behalf_of.harness);
            return Err(Refusal::HumanOnly.error());
        }
        if let Some(refusal) = messages_write_refusal(&on_behalf_of.grant_id, request, || {
            on_behalf_of.is_owner_assistant()
        }) {
            self.audit_human_only_denial(&subject, &on_behalf_of.harness);
            return Err(refusal.error());
        }
        if self.person_only_for_request(request, || {
            if on_behalf_of.is_owner_assistant() {
                CardDelegate::RemoteAssistant
            } else {
                CardDelegate::Ordinary
            }
        }) {
            self.audit_human_only_denial(&subject, &on_behalf_of.harness);
            return Err(Refusal::PersonCard.error());
        }
        Ok(())
    }

    /// Whether the kernel `kernel_id` looks for a guest's words before it vouches for an Assistant
    /// (`OnBehalfOf.assistant`), as far as this kernel's machine list knows.
    fn guest_check_of(&self, kernel_id: &str) -> GuestCheck {
        let (_, kernels) = self.owned.notification_inventory_projection.snapshot();
        match kernels
            .iter()
            .find(|kernel| kernel.kernel_id == kernel_id)
            .and_then(|kernel| kernel.local_protocol)
        {
            Some(version) if version >= ASSISTANT_GUEST_CHECK_PROTOCOL => GuestCheck::Yes,
            Some(_) => GuestCheck::Older,
            None => GuestCheck::Unknown,
        }
    }

    pub fn kernel_checks_for_guests(&self, kernel_id: &str) -> bool {
        self.guest_check_of(kernel_id) == GuestCheck::Yes
    }

    /// Why an Assistant on the kernel `kernel_id` is refused what only a kernel that checks for a
    /// guest's words may pass on, and whether trying again can help; None when it is allowed.
    ///
    /// Call it only where the answer without it is a refusal. The machine list can be older than
    /// that kernel's update, so the list is read again first. Requests share one such pass, and
    /// only the caller waits for it, holding nothing.
    pub async fn assistant_word_refusal(&self, kernel_id: &str) -> Option<(&'static str, bool)> {
        use crate::runtime::projection::machine_list_renewal::outcome_within;
        if self.kernel_checks_for_guests(kernel_id) {
            return None;
        }
        let list = self.owned.notification_inventory_projection.clone();
        let config = self.owned.config_projection.clone();
        let client = self.owned.relay_peer_client.clone();
        let now_ms = crate::session::unix_epoch_ms();
        let renewal = self
            .owned
            .notification_inventory_projection
            .renewal()
            .request(
                now_ms.saturating_sub(MACHINE_LIST_WAIT.as_millis() as u64),
                now_ms,
                move || async move {
                    client
                        .refresh_remote_inventory_projection(config, list)
                        .await
                        .map_err(|error| error.to_string())
                },
            );
        let renewed = outcome_within(renewal, MACHINE_LIST_WAIT).await;
        match self.guest_check_of(kernel_id) {
            GuestCheck::Yes => None,
            GuestCheck::Older if renewed == Some(Ok(())) => Some((
                "The other computer needs the current version of Chariox for this.",
                false,
            )),
            GuestCheck::Older | GuestCheck::Unknown => Some((
                "This computer does not know yet which version the other one runs. Try again in a moment.",
                true,
            )),
        }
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

    /// Whether an owner's agent driving a Room through reach must leave `answer` to the person:
    /// a card the person keeps, or a machine acquisition the owner was asked about. That is a
    /// payment the owner decides each time; this path has none of the requester checks of
    /// `agent answer --room` (`refuse_self_approval`).
    pub fn reach_answer_person_only(&self, answer: &RespondToInteractionRequest) -> bool {
        self.reach_answer_person_only_for(answer, None)
    }

    pub fn reach_answer_person_only_for(
        &self,
        answer: &RespondToInteractionRequest,
        reach: Option<&str>,
    ) -> bool {
        crate::runtime::state::machine_acquisition::is_machine_acquisition_decision(
            &answer.interaction_id,
        ) || crate::runtime::state::messages_runtime::is_sms_send_preview_interaction_id(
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

    fn person_only_for_request(
        &self,
        request: &LocalDaemonRequest,
        delegate: impl FnOnce() -> CardDelegate,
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
        delegate: &CardDelegate,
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

/// Standing-send rules outlive the grant that would set them, and a proposal is a local Room
/// agent's own card: no grant covers either (row 1336).
fn is_messages_rule_write(request: &LocalDaemonRequest) -> bool {
    is_agent_messages_write(request) && !is_sms_send(request)
}

/// Why a Messages write forwarded under `grant_id` is refused, if it is. A text itself is decided
/// by the kernel with the phone, from the person's switch there (row 1628).
fn messages_write_refusal(
    grant_id: &str,
    request: &LocalDaemonRequest,
    assistant: impl FnOnce() -> bool,
) -> Option<Refusal> {
    if is_messages_set_rules(request) && assistant() {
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

/// `restricted_request` for the caller behind `grant_id`. Signing the device in to or out of Cloud
/// is open to the owner's own agents (`reach:`, `sudo:`) only, and exporting a debug bundle is
/// open to the owner (`owner:`) and the owner's own agents (`reach:`) only: an accepted external
/// agent works on the kernel, it does not change whose account the kernel belongs to or export
/// kernel logs.
fn grant_restricted_request(grant_id: &str, request: &LocalDaemonRequest) -> bool {
    let owners_reach_or_owner = grant_id.starts_with(super::reach::REACH_PREFIX)
        || grant_id.starts_with(super::reach::OWNER_GRANT_PREFIX);
    let owners_agent = owners_reach_or_owner || grant_id.starts_with("sudo:");
    restricted_request(request)
        || (!owners_agent && changes_cloud_identity(request))
        || (!owners_reach_or_owner && matches!(request, LocalDaemonRequest::ExportDebugBundle(_)))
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
/// spend/protected configuration. Signing the device in to or out of Cloud is refused to external
/// agents on top of this (`grant_restricted_request`); approving a sign-in stays in the person's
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

/// Exceptions to the shared reach restrictions for the owner's Assistant alone.
/// The handler still enforces the same ownership and device constraints as for the person.
pub fn assistant_allowed_request(request: &LocalDaemonRequest) -> bool {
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
            | LocalDaemonRequest::ApproveCloudRelayLogin(_)
            | LocalDaemonRequest::CreatePairingInvite(_)
            | LocalDaemonRequest::JoinPairingInvite(_)
            | LocalDaemonRequest::CreateTerminalPairingLink(_)
            | LocalDaemonRequest::JoinTerminalPairingLink(_)
            | LocalDaemonRequest::JoinKernelLink(_)
            | LocalDaemonRequest::RecordPairedClient(_)
    )
}

/// The first released local protocol whose kernels vouch for an Assistant only while no guest wrote
/// in its turn. This compares a number that exists; it changes no protocol.
pub const ASSISTANT_GUEST_CHECK_PROTOCOL: u32 = 1117;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuestCheck {
    Yes,
    Older,
    /// Not in the machine list, or listed without its version. It counts as older.
    Unknown,
}

/// How long a request that would be refused waits for the machine list. A pass that began this
/// short a time ago is taken instead of a new one.
const MACHINE_LIST_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// What an Assistant could already do on the owner's other machines when its kernel did not yet
/// look for a guest's words (v0.1.2). A kernel that old gets this for its Assistant and nothing
/// else. The list stays as it is: a new right for Assistants does not belong here.
pub fn assistant_allowed_without_guest_check(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::OpenUserAppView(_)
            | LocalDaemonRequest::ListUserAppViews(_)
            | LocalDaemonRequest::CloseUserAppView(_)
            | LocalDaemonRequest::CallUserAppView(_)
            | LocalDaemonRequest::ApproveCloudRelayLogin(_)
            | LocalDaemonRequest::CreatePairingInvite(_)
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

/// External agents (`ExternalAgent` grants, not `reach:`, `owner:`, or `sudo:`) cannot perform
/// slice provider authentication operations; checking this before dispatch avoids any slice-existence
/// oracle on both origin and target kernels.
fn is_external_slice_auth_request(grant_id: &str, request: &LocalDaemonRequest) -> bool {
    let owners_agent = grant_id.starts_with(super::reach::REACH_PREFIX)
        || grant_id.starts_with(super::reach::OWNER_GRANT_PREFIX)
        || grant_id.starts_with("sudo:");
    !owners_agent
        && matches!(
            request,
            LocalDaemonRequest::StartSliceProviderLogin(_)
                | LocalDaemonRequest::ImportSliceProviderAuth(_)
                | LocalDaemonRequest::RemoveSliceProviderAuth(_)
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
