// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A12: goal policy on the shared task ledger.
use super::*;
mod adoption;
mod controls;
pub mod native_approval;
pub use adoption::adopt;
pub use controls::control;
use serde::{Deserialize, Serialize};

pub const CHECK_BOUND_MS: u64 = 60_000;
const EVALUATING_REASON: &str = "Evaluating original goal objective";
const VAULT_WAIT_REASON: &str = "Waiting for the Vault unlock";
pub const CHECK_IN_OCCURRENCE_PREFIX: &str = "goal-check-in-";
pub const RESULT_LIMIT: usize = 8_192;

fn schedule_wait_check_in(task: &mut AgentTaskExecution, now: u64) {
    if let (Some(goal), Some(wait)) = (&mut task.goal, &task.wait) {
        let check_in = now.saturating_add(u64::from(goal.check_in_minutes) * 60_000);
        goal.next_check_in_ms = Some(wait.deadline_ms.map_or(check_in, |d| d.min(check_in)));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentGoal {
    pub schema_version: u32,
    pub id: String,
    pub owner_user_id: String,
    pub room_id: String,
    pub agent_id: String,
    pub objective: String,
    pub original_prompt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_run_id: Option<String>,
    pub objective_revision: u64,
    pub created_at_ms: u64,
    pub active_elapsed_ms: u64,
    pub waiting_elapsed_ms: u64,
    pub state_since_ms: u64,
    pub check_in_minutes: u32,
    pub next_check_in_ms: Option<u64>,
    pub paused: bool,
    pub continuation_sequence: u64,
    pub check_count: u64,
    pub evaluation: Option<GoalEvaluation>,
    pub final_answer: Option<String>,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalEvaluation {
    pub origin: String,
    pub prompt_id: String,
    pub work_prompt_id: String,
    pub work_provider_run_id: Option<String>,
    pub objective_revision: u64,
    pub ledger_revision: u64,
    pub started_at_ms: u64,
    pub deadline_ms: u64,
    /// Set while the check waits on the owner (the Vault unlock); that time
    /// does not count against the service bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_at_ms: Option<u64>,
    /// The worker lease the check was dispatched under, when its agent is leased.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<CheckLease>,
    /// A worker restart that interrupted the check earns one more run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retried: bool,
    pub result: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckLease {
    pub worker_kernel_id: String,
    pub worker_machine_id: String,
    pub execution_lease_id: String,
    pub leased_agent_id: String,
}

impl CheckLease {
    /// The same signed worker identity on a new lease is the worker that came back.
    fn replaced_by(&self, now: &Self) -> bool {
        self.worker_kernel_id == now.worker_kernel_id
            && self.worker_machine_id == now.worker_machine_id
            && (self.execution_lease_id != now.execution_lease_id
                || self.leased_agent_id != now.leased_agent_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Assessment {
    Achieved {
        final_answer: String,
        evidence: Vec<String>,
    },
    Continue {
        reason: String,
        // Public references are informational on a continuation. They cannot
        // satisfy an obligation or authorize an achieved outcome.
        #[serde(default, rename = "evidence")]
        _evidence: Vec<String>,
    },
    Waiting {
        reason: String,
        registration_ids: Vec<String>,
        deadline_ms: u64,
    },
    Blocked {
        reason: String,
    },
}

/// Assessment references never admit sources: resolve only this task's live IDs.
/// Exact references win; a shortened reference must identify exactly one source.
pub fn resolve_live_registration_ids(
    supplied: &[String],
    registrations: &[Registration],
) -> Option<Vec<String>> {
    if supplied.is_empty() {
        return None;
    }
    let mut resolved = Vec::with_capacity(supplied.len());
    for id in supplied {
        if id.is_empty() {
            return None;
        }
        let source = if let Some(exact) = registrations.iter().find(|source| &source.id == id) {
            if !exact.live {
                return None;
            }
            &exact.id
        } else {
            let mut matches = registrations
                .iter()
                .filter(|source| source.live && source.id.starts_with(id.as_str()));
            let source = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            &source.id
        };
        resolved.push(source.clone());
    }
    resolved.sort();
    resolved.dedup();
    Some(resolved)
}

pub fn start(
    tx: &Transaction<'_>,
    task: String,
    owner: String,
    objective: String,
    minutes: u32,
    now: u64,
) -> Result<Outcome, DaemonError> {
    let mut t = load(tx, &task)?;
    if t.owner_user_id != owner
        || owner.is_empty()
        || !(1..=60).contains(&minutes)
        || objective.trim().is_empty()
        || objective.len() > RESULT_LIMIT
    {
        return Err(error(
            "goal needs an owner objective and a 1–60 minute interval",
        ));
    }
    if let Some(g) = &t.goal {
        return if g.objective == objective && g.check_in_minutes == minutes {
            Ok(Outcome::Task(t))
        } else {
            Err(error(
                "conflicting goal admission; edit the objective explicitly",
            ))
        };
    }
    if t.state != ExecutionState::Working || t.task_id != t.prompt_id || !t.obligations.is_empty() {
        return Err(error("goal admission must precede work"));
    }
    t.goal = Some(AgentGoal {
        schema_version: 1,
        id: format!("goal:{}", t.task_id),
        owner_user_id: owner,
        room_id: t.room_id.clone(),
        agent_id: t.agent_id.clone(),
        objective: crate::secret_redaction::redact_secrets(&objective).into_owned(),
        original_prompt_id: t.prompt_id.clone(),
        legacy_run_id: None,
        objective_revision: 1,
        created_at_ms: now,
        active_elapsed_ms: 0,
        waiting_elapsed_ms: 0,
        state_since_ms: now,
        check_in_minutes: minutes,
        next_check_in_ms: None,
        paused: false,
        continuation_sequence: 0,
        check_count: 0,
        evaluation: None,
        final_answer: None,
        evidence: vec![],
    });
    t.revision += 1;
    save(tx, &t)?;
    Ok(Outcome::Task(t))
}

pub fn clock(t: &mut AgentTaskExecution, now: u64) {
    if let Some(g) = &mut t.goal {
        let elapsed = now.saturating_sub(g.state_since_ms);
        match t.state {
            ExecutionState::Working => {
                g.active_elapsed_ms = g.active_elapsed_ms.saturating_add(elapsed)
            }
            ExecutionState::Waiting => {
                g.waiting_elapsed_ms = g.waiting_elapsed_ms.saturating_add(elapsed)
            }
            _ => (),
        }
        g.state_since_ms = now;
    }
}

pub fn blocked(t: &mut AgentTaskExecution, reason: &str) {
    t.state = ExecutionState::Blocked;
    t.blocked_revision = t.revision + 1;
    t.pending_prompt_id = None;
    t.reason = reason.into();
    if let Some(g) = &mut t.goal {
        g.next_check_in_ms = None;
    }
}

/// One persisted intent per work turn; duplicate EOF/ACK cannot spend again.
pub fn work_end(t: &mut AgentTaskExecution, has_answer: bool, valid_wait: bool, now: u64) -> bool {
    clock(t, now);
    if !has_answer && !valid_wait {
        blocked(
            t,
            "Goal provider ended without a public answer; reconcile failure and explicitly resume",
        );
        return false;
    }
    if t.goal.as_ref().is_some_and(|g| g.paused) {
        return false;
    }
    if completion::evaluation(t).is_some_and(|e| e.work_prompt_id == t.prompt_id) {
        return false;
    }
    let revision = completion::objective_revision(t);
    let count = t.goal.as_ref().map_or(0, |g| g.check_count) + 1;
    let prompt = format!(
        "{COMPLETION_CHECK_PROMPT_PREFIX}{}-{}-{}",
        t.task_id, revision, count
    );
    let check = GoalEvaluation {
        origin: "completion_check".into(),
        prompt_id: prompt.clone(),
        work_prompt_id: t.prompt_id.clone(),
        work_provider_run_id: t.provider_run_id.clone(),
        objective_revision: revision,
        ledger_revision: t.revision + 2,
        started_at_ms: now,
        deadline_ms: now.saturating_add(CHECK_BOUND_MS),
        paused_at_ms: None,
        lease: None,
        retried: false,
        result: None,
    };
    if let Some(g) = &mut t.goal {
        g.check_count = count;
        g.evaluation = Some(check);
    }
    t.pending_prompt_id = Some(prompt);
    t.state = ExecutionState::Working;
    t.reason = EVALUATING_REASON.into();
    true
}

const COMPLETION_CHECK_PROMPT_PREFIX: &str = "goal-check-";
pub fn is_completion_check_prompt_id(prompt_id: &str) -> bool {
    prompt_id.starts_with(COMPLETION_CHECK_PROMPT_PREFIX)
}
pub const CORRECTION_PROMPT_PREFIX: &str = "task-correction-";
/// The kernel's single correction instruction is internal protocol text; the
/// agent's answer to it stays visible, the instruction itself does not.
pub fn is_correction_prompt_id(prompt_id: &str) -> bool {
    prompt_id.starts_with(CORRECTION_PROMPT_PREFIX)
}
const GOAL_CONTINUE_PROMPT_PREFIX: &str = "goal-continue-";
/// The kernel's goal continuation instruction is internal protocol text; the
/// agent's work in that turn stays visible, the instruction itself does not.
pub fn is_goal_continuation_prompt_id(prompt_id: &str) -> bool {
    prompt_id.starts_with(GOAL_CONTINUE_PROMPT_PREFIX)
}
pub const OWNER_RESUME_PROMPT_PREFIX: &str = "task-resume-";
/// The owner's Resume is a UI action; the instruction the kernel sends the
/// agent for it is internal protocol text and never a user prompt row.
pub fn is_owner_resume_prompt_id(prompt_id: &str) -> bool {
    prompt_id.starts_with(OWNER_RESUME_PROMPT_PREFIX)
}
/// The ids of `task`'s kernel follow-up turns: what those with a number start with (the goal's own
/// next step, the owner's Resume), and the one of the kernel's single correction. The person sees
/// their work under the prompt that began the task.
pub fn follow_up_prompt_ids(task: &str) -> ([String; 2], String) {
    (
        [GOAL_CONTINUE_PROMPT_PREFIX, OWNER_RESUME_PROMPT_PREFIX]
            .map(|prefix| format!("{prefix}{task}-")),
        format!("{CORRECTION_PROMPT_PREFIX}{task}"),
    )
}
/// Extracts the owning `task_id` from a goal continuation, owner-resume, or completion-check
/// prompt id (`goal-continue-<task>-<seq>`, `task-resume-<task>-<rev>`, `goal-check-<task>-<rev>-<count>`).
pub fn task_id_from_follow_up_prompt(prompt: &str) -> Option<&str> {
    if let Some(rest) = prompt
        .strip_prefix(GOAL_CONTINUE_PROMPT_PREFIX)
        .or_else(|| prompt.strip_prefix(OWNER_RESUME_PROMPT_PREFIX))
    {
        let (task_id, suffix) = rest.rsplit_once('-')?;
        return (!task_id.is_empty()
            && !suffix.is_empty()
            && suffix.bytes().all(|b| b.is_ascii_digit()))
        .then_some(task_id);
    }
    if let Some(rest) = prompt.strip_prefix(COMPLETION_CHECK_PROMPT_PREFIX) {
        let (rest, count) = rest.rsplit_once('-')?;
        let (task_id, rev) = rest.rsplit_once('-')?;
        return (!task_id.is_empty()
            && !rev.is_empty()
            && !count.is_empty()
            && rev.bytes().all(|b| b.is_ascii_digit())
            && count.bytes().all(|b| b.is_ascii_digit()))
        .then_some(task_id);
    }
    None
}
const CATALOG_CONTINUATION_PROMPT_PREFIX: &str = "task-catalog:";
/// The turn that resumes a request after a tool-catalog reload replays the
/// person's own text; the person already sees it as the loader turn's prompt.
pub fn is_catalog_continuation_prompt_id(prompt_id: &str) -> bool {
    prompt_id.starts_with(CATALOG_CONTINUATION_PROMPT_PREFIX)
}
pub fn is_check(t: &AgentTaskExecution, prompt: &str) -> bool {
    completion::evaluation(t).is_some_and(|e| e.prompt_id == prompt)
}

pub fn evaluate(
    tx: &Transaction<'_>,
    task: String,
    prompt: String,
    mut result: String,
    now: u64,
) -> Result<Outcome, DaemonError> {
    let mut t = load(tx, &task)?;
    let e = completion::evaluation(&t).ok_or_else(|| error("no evaluation intent"))?;
    if e.prompt_id != prompt {
        return Err(error("uncorrelated completion check"));
    }
    if e.result.is_some()
        || t.state != ExecutionState::Working
        || t.pending_prompt_id.as_deref().unwrap_or(&t.prompt_id) != prompt
    {
        return Ok(Outcome::Settled {
            task: t,
            correction: false,
        });
    }
    clock(&mut t, now);
    let e = completion::evaluation(&t).unwrap();
    let valid = t.prompt_id == prompt
        && e.objective_revision == completion::objective_revision(&t)
        && e.ledger_revision <= t.revision
        && now <= e.deadline_ms
        && result.len() <= RESULT_LIMIT;
    result = crate::secret_redaction::redact_secrets(&result).into_owned();
    let result = result.trim();
    let result = result
        .strip_prefix("```json")
        .or_else(|| result.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .unwrap_or(result)
        .trim();
    let assessment = if valid && result.len() <= RESULT_LIMIT {
        serde_json::from_str::<Assessment>(result).ok()
    } else {
        None
    };
    let mut again = false;
    match assessment {
        None => blocked(&mut t, "Goal evaluation timed out, was malformed or stale; inspect the receipt and explicitly resume"),
        Some(Assessment::Blocked { reason }) if !reason.trim().is_empty() => blocked(&mut t, &reason),
        Some(Assessment::Achieved { final_answer, evidence }) if !final_answer.trim().is_empty() && !evidence.is_empty() && evidence.iter().all(|e| !e.trim().is_empty()) => {
            if t.obligations.iter().any(AgentObligation::requires_resolution) {
                if t.correction_used {
                    blocked(&mut t, "Repeated achieved claim with unresolved obligations; owner must resume or cancel");
                } else {
                    again = continue_work(&mut t, "Completion was rejected: resolve every open obligation, then wait, continue or block");
                    t.correction_used = true;
                }
            } else {
                t.state = ExecutionState::Done;
                t.wait = None;
                t.reason.clear();
                if let Some(g) = &mut t.goal { g.final_answer = Some(final_answer); g.evidence = evidence; g.next_check_in_ms = None; }
            }
        }
        Some(Assessment::Continue { reason, .. }) if !reason.trim().is_empty() => {
            // Honour a wait on live sources covering every obligation.
            if covered_wait(tx, &t, now)? {
                t.reason = reason;
                t.state = ExecutionState::Waiting;
                schedule_wait_check_in(&mut t, now);
            } else {
                again = continue_work(&mut t, &reason);
            }
        }
        Some(Assessment::Waiting { reason, registration_ids, deadline_ms }) if !reason.trim().is_empty() => {
            let regs = registrations(tx, &t.task_id)?;
            let registration_ids = resolve_live_registration_ids(&registration_ids, &regs).unwrap_or(registration_ids);
            let deadline = deadline_ms
                .min(t.wait.as_ref().and_then(|w| w.deadline_ms).unwrap_or(u64::MAX))
                .min(wakes::source_deadline(tx, &t, &registration_ids)?.unwrap_or(u64::MAX));
            let valid_sources = !registration_ids.is_empty() && deadline > now
                && registration_ids.iter().all(|id| regs.iter().any(|r| &r.id == id && r.live))
                && t.obligations.iter().filter(|o| o.requires_resolution())
                    .all(|o| regs.iter().any(|r| r.live && registration_ids.contains(&r.id) && r.obligation_id.as_deref() == Some(&o.id)));
            if !valid_sources {
                // A source that already completed leaves its obligation settling until
                // the agent acknowledges the receipt: send it there once, never the owner.
                if !t.correction_used && t.obligations.iter().any(|o| o.status == "settling") {
                    again = continue_work(&mut t, "Waiting was rejected: these sources already completed. Read the inbox and acknowledge each completion receipt, then answer");
                    t.correction_used = true;
                } else {
                    blocked(&mut t, "Goal waiting needs live sources covering all obligations and a finite deadline");
                }
            } else {
                let prior = t.wait.take();
                t.wait = Some(AgentWait {
                    registration_ids, deadline_ms: Some(deadline), started_at_ms: prior.as_ref().map_or(now, |w| w.started_at_ms),
                    inbox_cursor: prior.as_ref().map_or(0, |w| w.inbox_cursor),
                    last_checked_at_ms: now,
                });
                t.reason = reason;
                t.state = ExecutionState::Waiting;
                schedule_wait_check_in(&mut t, now);
            }
        }
        _ => blocked(&mut t, "Goal evaluation omitted its required answer/evidence or owner action; explicitly resume"),
    }
    let receipt = if result.len() > RESULT_LIMIT {
        serde_json::json!({"invalid":true,"reason":"completion_check result exceeds 8192 bytes"})
    } else {
        serde_json::from_str(result).unwrap_or_else(|_| serde_json::json!({"invalid":true}))
    };
    completion::evaluation_mut(&mut t).unwrap().result = Some(receipt);
    t.revision += 1;
    audit::audit(
        tx,
        "goal.evaluation",
        &prompt,
        serde_json::json!({"task_id":t.task_id,"goal_id":t.goal.as_ref().map(|g| &g.id),"objective_revision":completion::objective_revision(&t),"evaluation":completion::evaluation(&t),"disposition":t.state,"task_revision":t.revision}),
    )?;
    save(tx, &t)?;
    Ok(Outcome::Settled {
        task: t,
        correction: again,
    })
}

/// The turn's accepted wait still names live sources that cover every open obligation.
fn covered_wait(
    tx: &Transaction<'_>,
    t: &AgentTaskExecution,
    now: u64,
) -> Result<bool, DaemonError> {
    let Some(w) = &t.wait else {
        return Ok(false);
    };
    let regs = registrations(tx, &t.task_id)?;
    let live = |id: &String| regs.iter().any(|r| &r.id == id && r.live);
    Ok(w.deadline_ms.is_none_or(|deadline| deadline > now)
        && !w.registration_ids.is_empty()
        && w.registration_ids.iter().all(live)
        && t.obligations
            .iter()
            .filter(|o| o.requires_resolution())
            .all(|o| {
                regs.iter().any(|r| {
                    r.live
                        && w.registration_ids.contains(&r.id)
                        && r.obligation_id.as_deref() == Some(&o.id)
                })
            }))
}

fn continue_work(t: &mut AgentTaskExecution, reason: &str) -> bool {
    t.wait = None;
    t.reason = reason.into();
    let g = t.goal.as_mut().unwrap();
    g.continuation_sequence += 1;
    g.next_check_in_ms = None;
    t.pending_prompt_id = Some(format!(
        "{GOAL_CONTINUE_PROMPT_PREFIX}{}-{}",
        t.task_id, g.continuation_sequence
    ));
    true
}

/// Row 1477: keep a `/goal` task `Working` and allocate a fresh continuation prompt id after a
/// retryable provider error so the runtime can retry with bounded backoff before blocking.
pub fn retry_continuation(
    tx: &Transaction<'_>,
    task: String,
    prompt: String,
    attempt: u32,
    max_attempts: u32,
    reason: String,
    now: u64,
) -> Result<Outcome, DaemonError> {
    let mut t = load(tx, &task)?;
    let superseded = t
        .pending_prompt_id
        .as_deref()
        .is_some_and(|next| next != prompt);
    let matches_turn =
        t.prompt_id == prompt || t.pending_prompt_id.as_deref() == Some(prompt.as_str());
    if !matches_turn
        || superseded
        || t.state != ExecutionState::Working
        || t.goal.as_ref().is_none_or(|g| g.paused)
    {
        return Err(error("goal continuation is no longer active for retry"));
    }
    let retry_reason = format!(
        "Retrying goal continuation ({attempt}/{max_attempts}) after transient provider error: {reason}"
    );
    continue_work(&mut t, &retry_reason);
    t.provider_run_id = None;
    t.last_progress_at_ms = now;
    t.revision += 1;
    audit::audit(
        tx,
        "goal.continuation_retry",
        &prompt,
        serde_json::json!({
            "task_id": t.task_id,
            "goal_id": t.goal.as_ref().map(|g| &g.id),
            "attempt": attempt,
            "max_attempts": max_attempts,
            "pending_prompt_id": t.pending_prompt_id,
            "reason": reason,
            "task_revision": t.revision,
        }),
    )?;
    save(tx, &t)?;
    Ok(Outcome::Task(t))
}

/// The check of `prompt` while it is still pending and its service bound has run out.
fn expired_check<'a>(
    t: &'a AgentTaskExecution,
    prompt: &str,
    now: u64,
) -> Option<&'a GoalEvaluation> {
    completion::evaluation(t).filter(|check| {
        t.state == ExecutionState::Working
            && check.prompt_id == prompt
            && t.pending_prompt_id.as_deref().unwrap_or(&t.prompt_id) == prompt
            && check.result.is_none()
            && check.paused_at_ms.is_none()
            && now >= check.deadline_ms
    })
}

pub fn timeout(
    tx: &Transaction<'_>,
    task: String,
    prompt: String,
    now: u64,
) -> Result<Outcome, DaemonError> {
    let t = load(tx, &task)?;
    if expired_check(&t, &prompt, now).is_none() {
        return Ok(Outcome::Saved);
    }
    block_check(
        tx,
        t,
        prompt,
        now,
        "Goal completion check exceeded 60 seconds; inspect the exact delivery receipt and explicitly resume",
        "completion_check service bound exceeded",
    )
}

pub fn bind_check_lease(
    tx: &Transaction<'_>,
    task: String,
    prompt: String,
    lease: CheckLease,
) -> Result<Outcome, DaemonError> {
    let mut t = load(tx, &task)?;
    if !check_is_pending(&t, &prompt) {
        return Ok(Outcome::Saved);
    }
    completion::evaluation_mut(&mut t).unwrap().lease = Some(lease);
    save(tx, &t)?;
    Ok(Outcome::Task(t))
}

/// A leased worker that restarted inside a running check comes back on a new
/// lease without the check's turn. Once, the expired check is asked again under
/// a fresh bound; any other expiry (or a second one) stays `timeout`.
pub fn retry_check(
    tx: &Transaction<'_>,
    task: String,
    prompt: String,
    lease: CheckLease,
    now: u64,
) -> Result<Outcome, DaemonError> {
    let mut t = load(tx, &task)?;
    let interrupted = expired_check(&t, &prompt, now).is_some_and(|check| {
        !check.retried
            && check
                .lease
                .as_ref()
                .is_some_and(|bound| bound.replaced_by(&lease))
    });
    if !interrupted {
        return Ok(Outcome::Saved);
    }
    let retry_prompt = format!("{prompt}-retry");
    clock(&mut t, now);
    let check = completion::evaluation_mut(&mut t).unwrap();
    check.prompt_id = retry_prompt.clone();
    check.started_at_ms = now;
    check.deadline_ms = now.saturating_add(CHECK_BOUND_MS);
    check.lease = Some(lease);
    check.retried = true;
    t.pending_prompt_id = Some(retry_prompt);
    t.revision += 1;
    save(tx, &t)?;
    Ok(Outcome::Task(t))
}

/// The check is waiting on the owner's Vault unlock: its service bound stops
/// counting until `end_owner_wait`, and the task says what it waits for.
pub fn begin_owner_wait(
    tx: &Transaction<'_>,
    task: String,
    prompt: String,
    now: u64,
) -> Result<Outcome, DaemonError> {
    let mut t = load(tx, &task)?;
    if !check_is_pending(&t, &prompt) || completion::evaluation(&t).unwrap().paused_at_ms.is_some()
    {
        return Ok(Outcome::Saved);
    }
    pause_check_clock(&mut t, &prompt, now);
    t.reason = VAULT_WAIT_REASON.into();
    save(tx, &t)?;
    Ok(Outcome::Task(t))
}

/// The owner answered: an unlock gives the check back the time it waited; a
/// refusal ends the task Blocked with the reason and Resume.
pub fn end_owner_wait(
    tx: &Transaction<'_>,
    task: String,
    prompt: String,
    refusal: Option<String>,
    now: u64,
) -> Result<Outcome, DaemonError> {
    let mut t = load(tx, &task)?;
    if !check_is_pending(&t, &prompt) || completion::evaluation(&t).unwrap().paused_at_ms.is_none()
    {
        return Ok(Outcome::Saved);
    }
    if let Some(reason) = refusal {
        completion::evaluation_mut(&mut t).unwrap().paused_at_ms = None;
        return block_check(
            tx,
            t,
            prompt,
            now,
            &format!("{reason}; unlock the Vault and Resume"),
            "owner did not unlock the Vault",
        );
    }
    resume_check_clock(&mut t, &prompt, now);
    t.reason = EVALUATING_REASON.into();
    save(tx, &t)?;
    Ok(Outcome::Task(t))
}

/// Stops the service bound of the pending check `prompt` while the owner is asked something.
/// An earlier pause (the Vault unlock) keeps its start.
pub fn pause_check_clock(t: &mut AgentTaskExecution, prompt: &str, now: u64) {
    if let Some(check) = completion::evaluation_mut(t)
        .filter(|e| e.prompt_id == prompt && e.result.is_none() && e.paused_at_ms.is_none())
    {
        check.paused_at_ms = Some(now);
    }
}

/// Gives the check back the time it was paused.
pub fn resume_check_clock(t: &mut AgentTaskExecution, prompt: &str, now: u64) {
    let Some(check) = completion::evaluation_mut(t).filter(|e| e.prompt_id == prompt) else {
        return;
    };
    let Some(paused_at) = check.paused_at_ms.take() else {
        return;
    };
    let waited = now.saturating_sub(paused_at);
    // The bound stays exactly `CHECK_BOUND_MS` after the start the ledger validates.
    check.started_at_ms = check.started_at_ms.saturating_add(waited);
    check.deadline_ms = check.deadline_ms.saturating_add(waited);
}

fn check_is_pending(t: &AgentTaskExecution, prompt: &str) -> bool {
    t.state == ExecutionState::Working
        && t.pending_prompt_id.as_deref().unwrap_or(&t.prompt_id) == prompt
        && completion::evaluation(t).is_some_and(|e| e.prompt_id == prompt && e.result.is_none())
}

fn block_check(
    tx: &Transaction<'_>,
    mut t: AgentTaskExecution,
    prompt: String,
    now: u64,
    reason: &str,
    result_reason: &str,
) -> Result<Outcome, DaemonError> {
    clock(&mut t, now);
    blocked(&mut t, reason);
    completion::evaluation_mut(&mut t).unwrap().result = Some(serde_json::json!({
        "status":"blocked","reason":result_reason,"received_at_ms":now }));
    t.revision += 1;
    audit::audit(
        tx,
        "goal.evaluation",
        &prompt,
        serde_json::json!({"task_id":t.task_id,"goal_id":t.goal.as_ref().map(|g| &g.id),
        "evaluation":completion::evaluation(&t),"disposition":t.state,"task_revision":t.revision}),
    )?;
    save(tx, &t)?;
    Ok(Outcome::Task(t))
}
