// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-09 / MP-10 / MP-11 A03: agent timers and watched processes.
use super::*;
use crate::durable_state::agent_lifecycle::{self as ledger, AgentTaskExecution, AgentWake};

const MAX_DELAY_MS: u64 = 7 * 86_400_000;

fn label(args: &serde_json::Value) -> Result<String, DaemonError> {
    let label = args["label"].as_str().unwrap_or_default().trim();
    if label.is_empty() || label.chars().count() > 200 {
        return Err(ledger::error("label of 1-200 characters required"));
    }
    let label = metadata(label);
    if label.trim().is_empty() {
        return Err(ledger::error("visible label required after sanitization"));
    }
    Ok(label)
}

fn metadata(text: &str) -> String {
    super::super::agent_process_output::sanitize(text.as_bytes())
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

pub(in crate::runtime::state) fn new_wake(
    task: &AgentTaskExecution,
    kind: &str,
    label: String,
    now: u64,
) -> AgentWake {
    let id = format!("wake-{:032x}", rand::random::<u128>());
    AgentWake {
        registration_id: format!("completion-{id}"),
        id,
        task_id: task.task_id.clone(),
        room_id: task.room_id.clone(),
        agent_id: task.agent_id.clone(),
        kind: kind.into(),
        label,
        state: String::new(),
        created_at_ms: now,
        verified_at_ms: None,
        next_due_ms: None,
        interval_ms: None,
        summary: String::new(),
        detail: serde_json::Value::Null,
        command: vec![],
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
    }
}

impl KernelRuntimeState {
    /// The agent's armed watch of exactly this command, label, match text and directory, if any.
    #[cfg(test)]
    pub(in crate::runtime::state) fn process_already_watched(
        &self,
        task: &AgentTaskExecution,
        args: &serde_json::Value,
    ) -> Result<Option<AgentWake>, DaemonError> {
        self.process_already_watched_with_vault(task, args, None)
    }

    fn process_already_watched_with_vault(
        &self,
        task: &AgentTaskExecution,
        args: &serde_json::Value,
        vault_spec: Option<&super::super::vault_command::VaultCommandSpec>,
    ) -> Result<Option<AgentWake>, DaemonError> {
        let Ok(argv) = serde_json::from_value::<Vec<String>>(args["argv"].clone()) else {
            return Ok(None);
        };
        let Ok(label) = label(args) else {
            return Ok(None);
        };
        let pattern = args["match_text"].as_str().map(metadata);
        let cwd = args["cwd"].as_str();
        let Ok(confinement) =
            super::super::agent_process_watch::ProcessConfinement::parse(args.get("confinement"))
        else {
            return Ok(None);
        };
        let vault = vault_spec.map(|spec| spec.to_wake_detail());
        let Ok(disposable_home) = super::super::agent_process_watch::parse_disposable_home(
            args.get("disposable_home"),
            confinement,
        ) else {
            return Ok(None);
        };
        let store = &self.owned.durable_state_store;
        // Only a watch this task can wait on: its own, or one whose task has ended. An earlier
        // task that still waits keeps its watch (a later wait takes it over at its yield), so
        // the requester gets a watch of its own as before.
        let holders = store.agent_tasks(Some(&task.room_id), Some(&task.agent_id))?;
        let usable = |holder: &str| {
            holder == task.task_id
                || holders.iter().any(|t| {
                    t.task_id == holder
                        && t.state == crate::durable_state::agent_lifecycle::ExecutionState::Done
                })
        };
        Ok(store
            .agent_wakes(Some(&task.room_id), Some(&task.agent_id))?
            .into_iter()
            .find(|w| {
                usable(&w.task_id)
                    && w.kind == "process"
                    && matches!(w.state.as_str(), "scheduled" | "starting" | "running")
                    && w.command == argv
                    && w.label == label
                    && w.match_text == pattern
                    && w.detail["cwd"].as_str() == cwd
                    && super::super::agent_process_watch::ProcessConfinement::from_wake_detail(
                        &w.detail,
                    ) == confinement
                    && w.detail.get("vault") == vault.as_ref()
                    && w.detail["disposable_home"].as_bool().unwrap_or(false) == disposable_home
            }))
    }

    pub(super) async fn dispatch_agent_wake_tool(
        &self,
        run: Option<&crate::provider::RuntimeProviderRun>,
        name: &str,
        args: &serde_json::Value,
        task: &AgentTaskExecution,
    ) -> Result<serde_json::Value, DaemonError> {
        let store = &self.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        Ok(match name {
            "chariox.events.wakes" => self.list_agent_wakes(task, args, now)?,
            "chariox.events.timer" => {
                let delay = args["delay_ms"]
                    .as_u64()
                    .filter(|d| (1_000..=MAX_DELAY_MS).contains(d))
                    .ok_or_else(|| ledger::error("delay_ms between 1000 and 7 days required"))?;
                let interval = match args.get("interval_ms").filter(|v| !v.is_null()) {
                    None => None,
                    Some(v) => Some(
                        v.as_u64()
                            .filter(|i| (60_000..=MAX_DELAY_MS).contains(i))
                            .ok_or_else(|| {
                                ledger::error("interval_ms between 60000 and 7 days required")
                            })?,
                    ),
                };
                let declared = args["declare"].as_bool().unwrap_or(false);
                if declared && interval.is_some() {
                    return Err(ledger::error(
                        "a declared wait wakes you once: pass delay_ms, not interval_ms",
                    ));
                }
                let mut wake = new_wake(task, "timer", label(args)?, now);
                wake.state = "scheduled".into();
                wake.next_due_ms = Some(now + delay);
                wake.interval_ms = interval;
                if declared {
                    wake.detail = serde_json::json!({"declared": true});
                }
                self.arm_wake_source(task, &wake)?;
                let verified = self.await_wake_verification(&wake.id).await;
                if verified.is_none() {
                    self.wake_notice(&wake, format!("Wake alert: '{}' was created but the wake scheduler did not confirm it within 5 s; the kernel sweep fires it when due", wake.label));
                } else {
                    self.refresh_wake_projection(&task.room_id);
                }
                serde_json::json!({"wake_id":wake.id,"registration_id":wake.registration_id,"first_fire_at_ms":wake.next_due_ms,"interval_ms":interval,"scheduler_confirmed":verified.is_some(),"verified_at_ms":verified})
            }
            "chariox.events.terminal" => {
                let until: Vec<crate::transport::runtime_tools::TerminalWaitCondition> =
                    serde_json::from_value(args["until"].clone())
                        .ok()
                        .filter(|u: &Vec<_>| (1..=8).contains(&u.len()))
                        .ok_or_else(|| ledger::error("1-8 conditions in until required"))?;
                let host = crate::transport::runtime_tools::TerminalHost::from_arguments(
                    args["host_agent"].as_str().map(str::to_string),
                    args["home_kernel"].as_bool().unwrap_or(false),
                )
                .map_err(ledger::error)?;
                let host_agent = self
                    .terminal_tool_host(&task.room_id, &task.agent_id, &host)
                    .map_err(|error| ledger::error(error.to_string()))?
                    .filter(|agent| {
                        self.owned
                            .agent_store
                            .get_agent(agent)
                            .is_ok_and(|agent| agent.remote_execution().is_some())
                    });
                let detail = super::super::terminal_wake::TerminalWakeDetail {
                    terminal_id: args["terminal_id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| ledger::error("terminal_id required"))?
                        .to_string(),
                    until: super::terminal::watches(until),
                    after_offset: args["after_offset"].as_u64(),
                    armed_at_offset: None,
                    host_agent,
                };
                let wake = new_wake(task, super::super::terminal_wake::KIND, label(args)?, now);
                self.arm_terminal_wake(task, wake, detail).await?
            }
            "chariox.events.process" => {
                use super::super::agent_process_watch::{
                    parse_disposable_home, resolve_timeout_ms, ProcessConfinement,
                };
                let confinement = ProcessConfinement::parse(args.get("confinement"))?;
                if let Some(pid) = args.get("pid").filter(|pid| !pid.is_null()) {
                    if args.get("confinement").is_some_and(|v| !v.is_null()) {
                        return Err(ledger::error(
                            "confinement applies only when starting argv, not when handing over a pid",
                        ));
                    }
                    if args.get("timeout_ms").is_some_and(|v| !v.is_null())
                        || args.get("disposable_home").is_some_and(|v| !v.is_null())
                    {
                        return Err(ledger::error(
                            "timeout_ms and disposable_home apply only when starting argv, not when handing over a pid",
                        ));
                    }
                    if args.get("argv").is_some_and(|argv| !argv.is_null()) {
                        return Err(ledger::error(
                            "pass argv to start a command, or pid to hand over one you started, not both",
                        ));
                    }
                    if args.get("origin").is_some_and(|v| !v.is_null())
                        || args.get("env").is_some_and(|v| !v.is_null())
                        || args.get("stdin").is_some_and(|v| !v.is_null())
                    {
                        return Err(ledger::error(
                            "Vault credentials (origin, env, stdin) require argv, not pid",
                        ));
                    }
                    let pid = pid
                        .as_u64()
                        .and_then(|pid| u32::try_from(pid).ok())
                        .ok_or_else(|| ledger::error("pid must be a process ID"))?;
                    let Some(run) = run else {
                        return Err(ledger::error(
                            "a PID is handed over from a running turn of the agent that started it",
                        ));
                    };
                    if self
                        .owned
                        .agent_store
                        .get_agent(&task.agent_id)?
                        .remote_execution()
                        .is_some()
                    {
                        return Err(ledger::error(
                            "this agent runs on a leased worker; start the command with argv instead",
                        ));
                    }
                    return self.adopt_handed_over_process(task, run, pid, label(args)?);
                }
                let vault_spec =
                    match super::super::vault_command::parse_optional_vault_command_spec(args)? {
                        Some(spec) => Some(self.resolve_vault_command_spec(None, spec).await?),
                        None => None,
                    };
                let timeout_ms = resolve_timeout_ms(args.get("timeout_ms"), confinement)?;
                let disposable_home =
                    parse_disposable_home(args.get("disposable_home"), confinement)?;
                // Row 470: a second watcher of the same command, label and Vault handles is the
                // first one; its registration is the one to wait on, and a wait takes it over from
                // its task.
                if let Some(first) =
                    self.process_already_watched_with_vault(task, args, vault_spec.as_ref())?
                {
                    let mut reply = serde_json::json!({"wake_id":first.id,"registration_id":first.registration_id,"pid":first.pid,"verified_at_ms":first.verified_at_ms,"already_watching":true,"confinement":ProcessConfinement::from_wake_detail(&first.detail).as_str()});
                    if let Some(deadline_ms) = first.detail["deadline_ms"].as_u64() {
                        reply["deadline_ms"] = serde_json::json!(deadline_ms);
                    }
                    if let Some(home) = first.detail["disposable_home_path"].as_str() {
                        reply["disposable_home"] = serde_json::json!(home);
                    }
                    if let Some(tmp) = first.detail["tmp_dir"].as_str() {
                        reply["tmp_dir"] = serde_json::json!(tmp);
                    }
                    return Ok(reply);
                }
                let make_detail = |cwd: Option<&str>, confinement: ProcessConfinement| {
                    let mut detail =
                        serde_json::json!({"cwd": cwd, "confinement": confinement.as_str()});
                    if let Some(spec) = &vault_spec {
                        detail["vault"] = spec.to_wake_detail();
                    }
                    detail
                };
                let agent = self.owned.agent_store.get_agent(&task.agent_id)?;
                if agent.remote_execution().is_some() {
                    if confinement == ProcessConfinement::Unconfined {
                        return Err(ledger::error(
                            "unconfined watched processes are not supported on leased workers; run on the owner's local host kernel or use default confined mode",
                        ));
                    }
                    if disposable_home {
                        return Err(ledger::error(
                            "disposable_home is only supported on local host unconfined watched processes",
                        ));
                    }
                    if timeout_ms.is_some() {
                        return Err(ledger::error(
                            "timeout_ms is only supported on local host watched processes, not leased workers",
                        ));
                    }
                    let argv: Vec<String> = serde_json::from_value(args["argv"].clone())
                        .ok()
                        .filter(|a: &Vec<String>| {
                            crate::room_exec::validate_command_argv(a)
                                && a.iter().all(|s| !s.chars().any(char::is_control))
                        })
                        .ok_or_else(|| {
                            ledger::error(format!(
                                "argv of 1-{} arguments (at most {} bytes total) required",
                                crate::room_exec::MAX_COMMAND_ARGS,
                                crate::room_exec::MAX_COMMAND_TOTAL_BYTES,
                            ))
                        })?;
                    let pattern = args["match_text"].as_str().map(metadata);
                    if pattern
                        .as_ref()
                        .is_some_and(|p| p.is_empty() || p.len() > 200)
                    {
                        return Err(ledger::error("match_text of 1-200 bytes required"));
                    }
                    if let Some(spec) = &vault_spec {
                        for (id, target) in spec.uses() {
                            self.preflight_workspace_vault_use(&task.agent_id, id, &target)?;
                        }
                    }
                    let mut wake = new_wake(task, "process", label(args)?, now);
                    wake.command = argv;
                    wake.match_text = pattern;
                    wake.detail = make_detail(args["cwd"].as_str(), ProcessConfinement::Confined);
                    let wake = self
                        .start_home_leased_process(
                            wake,
                            args["cwd"].as_str().map(str::to_string),
                            None,
                            &task.task_id,
                            &task.prompt_id,
                        )
                        .await?;
                    return Ok(
                        serde_json::json!({"wake_id":wake.id,"registration_id":wake.registration_id,"pid":wake.pid,"verified_at_ms":wake.verified_at_ms,"execution":"leased_worker","confinement":ProcessConfinement::Confined.as_str()}),
                    );
                }
                if !cfg!(any(target_os = "linux", target_os = "macos")) {
                    return Err(ledger::error(
                        "watched processes need Linux or macOS process ownership verification",
                    ));
                }
                let Some(run) = run else {
                    tracing::warn!(
                        task_id = %task.task_id,
                        room_id = %task.room_id,
                        agent_id = %task.agent_id,
                        "refused chariox.events.process: watched processes require an active unrestricted build agent"
                    );
                    return Err(ledger::error(
                        super::super::agent_process_watch::inactive_build_turn_refusal(
                            "this command",
                        ),
                    ));
                };
                let run = self.watched_process_run(run.id())?;
                if confinement == ProcessConfinement::Unconfined {
                    self.authorize_unconfined_watched_process(
                        &task.room_id,
                        &task.agent_id,
                        &task.owner_user_id,
                        &run,
                    )?;
                }
                let cwd = super::super::agent_process_watch::watched_process_cwd(
                    &run,
                    args["cwd"].as_str(),
                )?;
                let argv = super::super::agent_process_watch::command_argv(&args["argv"], false)?;
                let match_text = match args["match_text"].as_str() {
                    Some(m) if m.is_empty() || m.len() > 200 => {
                        return Err(ledger::error("match_text of 1-200 bytes required"))
                    }
                    other => other.map(metadata),
                };
                if match_text.as_ref().is_some_and(|m| m.is_empty()) {
                    return Err(ledger::error(
                        "visible match_text required after sanitization",
                    ));
                }
                let mut wake = new_wake(task, "process", label(args)?, now);
                wake.command = argv.clone();
                wake.match_text = match_text;
                let deadline_ms = timeout_ms.map(|ms| now.saturating_add(ms));
                let mut detail = make_detail(args["cwd"].as_str(), confinement);
                detail["disposable_home"] = serde_json::json!(disposable_home);
                if let Some(deadline_ms) = deadline_ms {
                    detail["deadline_ms"] = serde_json::json!(deadline_ms);
                }
                wake.detail = detail;
                self.approve_agent_process(&run, &wake, &cwd, &task.prompt_id)
                    .await?;
                let run = self.watched_process_run(run.id())?;
                if confinement == ProcessConfinement::Unconfined {
                    self.authorize_unconfined_watched_process(
                        &task.room_id,
                        &task.agent_id,
                        &task.owner_user_id,
                        &run,
                    )?;
                }
                self.authorize_current_external_command()?;
                let (run, vault) = match &vault_spec {
                    Some(spec) => {
                        self.hold_until_unlocked(&task.room_id, &task.agent_id)
                            .await?;
                        let context = self.vault_agent_context_for_run(&run)?;
                        let injection = self
                            .read_vault_command_injection(&context, spec, "events_process")
                            .await?;
                        let run = self.watched_process_run(run.id())?;
                        self.authorize_current_external_command()?;
                        (run, injection)
                    }
                    None => (
                        run,
                        super::super::vault_command::VaultCommandInjection::default(),
                    ),
                };
                let wake = self
                    .start_agent_process_with_vault(
                        wake,
                        &run,
                        super::super::agent_process_watch::WatchedProcessStart {
                            argv,
                            cwd,
                            task: &task.task_id,
                            prompt: &task.prompt_id,
                            vault,
                        },
                    )
                    .await?;
                self.refresh_wake_projection(&task.room_id);
                let mut reply = serde_json::json!({"wake_id":wake.id,"registration_id":wake.registration_id,"pid":wake.pid,"verified_at_ms":wake.verified_at_ms,"confinement":confinement.as_str()});
                if let Some(deadline_ms) = wake.detail["deadline_ms"].as_u64() {
                    reply["deadline_ms"] = serde_json::json!(deadline_ms);
                }
                if let Some(home) = wake.detail["disposable_home_path"].as_str() {
                    reply["disposable_home"] = serde_json::json!(home);
                }
                if let Some(tmp) = wake.detail["tmp_dir"].as_str() {
                    reply["tmp_dir"] = serde_json::json!(tmp);
                }
                reply
            }
            "chariox.events.cancel_wake" => {
                let id = args["wake_id"]
                    .as_str()
                    .ok_or_else(|| ledger::error("wake_id required"))?;
                if super::super::agent_task_owner_interactions::is_blocked_task_decision(id) {
                    let withdrawn = self.owned.withdraw_own_blocked_task_card(
                        &task.room_id,
                        &task.agent_id,
                        id,
                    )?;
                    if !withdrawn {
                        return Err(ledger::error("wake unavailable"));
                    }
                    self.refresh_wake_projection(&task.room_id);
                    return Ok(serde_json::json!({
                        "cancel_requested": id,
                        "process_signalled": false,
                        "settled": true,
                        "final_state": "cancelled",
                    }));
                }
                let wake = match store.agent_wake(id)? {
                    Some(wake) => wake,
                    None => store
                        .agent_wakes(Some(&task.room_id), Some(&task.agent_id))?
                        .into_iter()
                        .find(|w| {
                            w.kind == super::super::owner_wait::KIND
                                && w.detail["interaction_id"].as_str() == Some(id)
                        })
                        .ok_or_else(|| ledger::error("wake unavailable"))?,
                };
                // Row 1216: a card outlives the work that raised it; its asker withdraws it from
                // any later turn.
                if wake.task_id != task.task_id
                    && matches!(
                        wake.kind.as_str(),
                        super::super::interaction_wake::KIND | super::super::owner_wait::KIND
                    )
                {
                    let card = wake.detail["interaction_id"]
                        .as_str()
                        .unwrap_or(&wake.id)
                        .to_owned();
                    let status = self
                        .withdraw_agent_card(&task.room_id, &task.agent_id, &card)
                        .await?;
                    if status == WithdrawCardStatus::NotRaiser {
                        return Err(ledger::error("wake unavailable"));
                    }
                    let state = store
                        .agent_wake(&wake.id)?
                        .map(|w| w.state)
                        .unwrap_or_default();
                    return Ok(serde_json::json!({
                        "cancel_requested": id,
                        "process_signalled": false,
                        "settled": true,
                        "final_state": state,
                    }));
                }
                let wake_id = wake.id.clone();
                let terminated = self
                    .cancel_agent_wake(&wake, &task.task_id, Some(&task.prompt_id))
                    .await?;
                self.refresh_wake_projection(&wake.room_id);
                // A wake that already ended (fired, exited, lost, cancelled) has
                // nothing left to stop: report it settled with how it ended so
                // the agent does not arm a replacement.
                let state = store
                    .agent_wake(&wake_id)?
                    .map(|w| w.state)
                    .unwrap_or_default();
                let settled = matches!(state.as_str(), "fired" | "exited" | "lost" | "cancelled");
                let mut result = serde_json::json!({"cancel_requested":id,"process_signalled":terminated,"settled":settled});
                if settled {
                    result["final_state"] = state.into();
                }
                result
            }
            _ => return Err(ledger::error("unknown wake tool")),
        })
    }

    /// Withdraws an open card raised by `caller_agent_id` in `room`, closing it everywhere.
    /// Never approves a card and refuses cards raised by another agent.
    pub(crate) async fn withdraw_agent_card(
        &self,
        room: &str,
        caller_agent_id: &str,
        interaction_id: &str,
    ) -> Result<WithdrawCardStatus, DaemonError> {
        let store = &self.owned.durable_state_store;
        if super::super::agent_task_owner_interactions::is_blocked_task_decision(interaction_id) {
            return match self.owned.withdraw_own_blocked_task_card(
                room,
                caller_agent_id,
                interaction_id,
            ) {
                Ok(true) => {
                    self.refresh_wake_projection(room);
                    Ok(WithdrawCardStatus::Withdrawn)
                }
                Ok(false) => Ok(WithdrawCardStatus::UnknownInteraction),
                Err(error) if error.to_string().contains("Only the agent that raised") => {
                    Ok(WithdrawCardStatus::NotRaiser)
                }
                Err(error) => Err(error),
            };
        }
        let wake = match store.agent_wake(interaction_id)? {
            Some(wake) => Some(wake),
            None => store.agent_wakes(Some(room), None)?.into_iter().find(|w| {
                w.kind == super::super::owner_wait::KIND
                    && w.detail["interaction_id"].as_str() == Some(interaction_id)
            }),
        };
        if let Some(wake) = wake {
            if wake.room_id != room || wake.agent_id != caller_agent_id {
                return Ok(WithdrawCardStatus::NotRaiser);
            }
            if matches!(
                wake.state.as_str(),
                "fired" | "exited" | "lost" | "cancelled"
            ) {
                if wake.kind == super::super::interaction_wake::KIND {
                    let _ = self
                        .owned
                        .remove_async_question(&wake, "Question is no longer pending");
                } else if wake.kind == super::super::owner_wait::KIND {
                    self.withdraw_owner_wait_card(&wake);
                }
                return Ok(WithdrawCardStatus::AlreadyClosed);
            }
            if let Some(task) = self
                .asking_task_for_turn(room, caller_agent_id)
                .ok()
                .filter(|task| task.task_id == wake.task_id)
            {
                self.cancel_agent_wake(&wake, &task.task_id, Some(&task.prompt_id))
                    .await?;
            } else {
                if let Ok(driver) = self.owned.agent_wakes.drivers.get(&wake.kind) {
                    let _ = driver.cancel(&wake)?;
                }
                store.agent_lifecycle(
                    crate::durable_state::agent_lifecycle::Operation::SettleSupersededWake {
                        id: wake.id.clone(),
                    },
                )?;
                self.close_cards_following(&wake);
            }
            self.refresh_wake_projection(room);
            return Ok(WithdrawCardStatus::Withdrawn);
        }
        let session = self.owned.session_store.get_session(room)?;
        let Some(interaction) = session
            .active_interactions()
            .iter()
            .find(|i| i.id() == interaction_id)
        else {
            return Ok(WithdrawCardStatus::UnknownInteraction);
        };
        let is_raiser = interaction.agent_id() == Some(caller_agent_id)
            || interaction.related_agent_id() == Some(caller_agent_id);
        if !is_raiser {
            return Ok(WithdrawCardStatus::NotRaiser);
        }
        self.owned
            .withdraw_runtime_interaction(room, interaction_id)?;
        self.owned.person_inbox_changes.record_change();
        Ok(WithdrawCardStatus::Withdrawn)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WithdrawCardStatus {
    Withdrawn,
    AlreadyClosed,
    NotRaiser,
    UnknownInteraction,
}

#[cfg(test)]
mod security_tests {
    use super::*;
    use crate::durable_state::agent_lifecycle::Operation;

    #[test]
    fn security_f13_wake_label_strips_terminal_controls() {
        let result =
            label(&serde_json::json!({"label":"safe\u{1b}[2J\u{1b}]0;forged-title\u{7}\u{85}end"}))
                .unwrap();
        assert!(
            !result.chars().any(char::is_control),
            "unsafe label retained: {result:?}"
        );
        assert!(
            !result.contains("forged-title"),
            "OSC payload must not become visible metadata"
        );
    }

    async fn fixture(
        provider: &str,
        native: bool,
    ) -> (
        KernelRuntimeState,
        crate::provider::RuntimeProviderRun,
        AgentTaskExecution,
        crate::test_support::TestWorktree,
    ) {
        use crate::provider::*;
        let worktree = crate::test_support::TestWorktree::new("security-wake-admission");
        let mut app =
            crate::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let mut request =
            LaunchProviderRequest::new(session.id(), provider, provider, "default", "test-model")
                .with_agent_id(agent.id())
                .with_execution_mode(AgentExecutionMode::Build)
                .with_permission_level(AgentPermissionLevel::Yolo)
                .with_client_interface(if native {
                    ProviderClientInterface::NativeTui
                } else {
                    ProviderClientInterface::Chariox
                });
        request.write_access_mode = ProviderWriteAccessMode::Unrestricted;
        let mut run = RuntimeProviderRun::new(
            "security-run",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "security-wake".into(),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: BTreeMap::new(),
                pty_env_remove: vec![],
                working_directory: Some(worktree.path().to_path_buf()),
                structured_endpoint: None,
            },
        );
        let ledger::Outcome::Task(task) = app
            .durable_state_store()
            .agent_lifecycle(Operation::Begin {
                owner: "owner".into(),
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: "security-turn".into(),
                run: Some(run.id().into()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap()
        else {
            panic!("task required")
        };
        // Watched processes read the agent's current run from the provider store.
        run.mark_running();
        app.providers_mut().insert_run_for_test(run.clone());
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::new(tokio::sync::Mutex::new(app)),
            1,
        );
        (router.runtime_state(), run, task, worktree)
    }

    #[tokio::test]
    async fn security_f10_claude_native_yolo_cannot_launch_without_current_user_approval() {
        let (state, run, task, _worktree) = fixture("claude", true).await;
        let result = state
            .dispatch_agent_wake_tool(
                Some(&run),
                "chariox.events.process",
                &serde_json::json!({"label":"approval-test", "argv":["/bin/sleep","0.1"]}),
                &task,
            )
            .await;
        state.owned.agent_wakes.processes.shutdown();
        assert!(
            result.is_err(),
            "launch-time bypass is insufficient without live approval: {result:?}"
        );
        assert!(
            state
                .owned
                .durable_state_store
                .agent_wakes(Some(&task.room_id), Some(&task.agent_id))
                .unwrap()
                .is_empty(),
            "denied calls must not create a launch intent"
        );
    }
    #[tokio::test]
    async fn review_r1_control_arguments_are_refused_before_launch() {
        let (state, run, task, _worktree) = fixture("codex", false).await;
        for argument in ["safe\u{1b}[31mready", "line\nnext", "safe\u{85}"] {
            let result = state
                .dispatch_agent_wake_tool(
                    Some(&run),
                    "chariox.events.process",
                    &serde_json::json!({"label":"safe", "argv":["/bin/echo", argument]}),
                    &task,
                )
                .await;
            state.owned.agent_wakes.processes.shutdown();
            assert!(
                result.is_err(),
                "MP-11 R1: differing display/execution must be refused: {result:?}"
            );
        }
        assert!(state
            .owned
            .durable_state_store
            .agent_wakes(Some(&task.room_id), Some(&task.agent_id))
            .unwrap()
            .is_empty());
    }
    #[tokio::test]
    async fn review_r1_changed_argv_cannot_reuse_an_approval() {
        let (state, run, task, worktree) = fixture("codex", false).await;
        let mut wake = new_wake(
            &task,
            "process",
            "approved echo".into(),
            crate::session::unix_epoch_ms(),
        );
        wake.command = vec!["/bin/echo".into(), "two words".into(), "".into()];
        let result = state
            .start_agent_process(
                wake,
                vec!["/bin/echo".into(), "different".into()],
                worktree.path().to_path_buf(),
                &task.task_id,
                &task.prompt_id,
                &run,
            )
            .await;
        state.owned.agent_wakes.processes.shutdown();
        assert!(
            result.is_err(),
            "MP-11 R1: a changed vector requires fresh approval"
        );
        assert!(state
            .owned
            .durable_state_store
            .agent_wakes(Some(&task.room_id), Some(&task.agent_id))
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn review_r1_safe_argument_boundaries_survive_metadata_retention() {
        if !crate::test_support::has_user_namespaces() {
            return;
        }
        let (state, run, task, _worktree) = fixture("codex", false).await;
        let argv = vec!["/bin/echo", "two words", "", "quote\"and\\slash"];
        let result = state.dispatch_agent_wake_tool(Some(&run), "chariox.events.process",
            &serde_json::json!({"label":"safe\u{1b}[2Jlabel", "argv":argv, "match_text":"\u{1b}[31mready\u{85}"}), &task).await;
        state.owned.agent_wakes.processes.shutdown();
        result.unwrap();
        let wake = state
            .owned
            .durable_state_store
            .agent_wakes(Some(&task.room_id), Some(&task.agent_id))
            .unwrap()
            .remove(0);
        assert_eq!(wake.command, argv);
        assert!(!wake.label.chars().any(char::is_control));
        assert_eq!(wake.match_text.as_deref(), Some("ready"));
        let shown = serde_json::to_string(&wake.command).unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&shown).unwrap(),
            wake.command
        );
    }

    #[tokio::test]
    async fn process_wake_without_active_run_uses_plain_build_access_wording() {
        let (state, _run, task, _worktree) = fixture("codex", false).await;
        let refused = state
            .dispatch_agent_wake_tool(
                None,
                "chariox.events.process",
                &serde_json::json!({"label":"inactive", "argv":["/bin/true"]}),
                &task,
            )
            .await
            .unwrap_err()
            .to_string();
        state.owned.agent_wakes.processes.shutdown();
        assert!(
            refused.contains("This Room cannot run this command")
                && refused.contains("active Build turn")
                && refused.contains("Build access"),
            "unexpected refusal: {refused}"
        );
        assert!(
            !refused.contains("watched processes")
                && !refused.contains("active unrestricted build agent"),
            "internal wording leaked: {refused}"
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod sibling_worktree_tests;

#[cfg(all(test, target_os = "linux"))]
mod confinement_tests;
