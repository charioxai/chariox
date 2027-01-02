// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! A shell that OpenCode moved out of a foreground call is still its command.
//! The call or even the prompt can end before the next process sample.
use super::{observation_for_key, sampling, still, StillCommand, COMMAND_START_SLACK_MS};
use crate::provider::RuntimeProviderRun;
use crate::runtime::kernel_access::process::{inspect, ProcessIdentity};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Shell {
    pub room: String,
    pub agent: String,
    pub run: String,
    pub call: String,
    /// Active Chariox prompt that owned this turn when the shell timed out, if any.
    #[serde(default)]
    pub prompt: Option<String>,
    identity: ProcessIdentity,
    started: u64,
    ended: u64,
    pub announced: bool,
}

pub struct ActiveShell {
    pub shell: Shell,
    pub process_id: String,
    pub still: Option<StillCommand>,
}

type Shells = BTreeMap<(String, u32), Shell>;

fn shells() -> MutexGuard<'static, Shells> {
    static SHELLS: OnceLock<Mutex<Shells>> = OnceLock::new();
    SHELLS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn active_prompts() -> MutexGuard<'static, BTreeMap<String, String>> {
    static ACTIVE_PROMPTS: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();
    ACTIVE_PROMPTS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

pub fn set_active_prompt(run_id: &str, prompt_id: Option<&str>) {
    let mut prompts = active_prompts();
    match prompt_id {
        Some(prompt_id) => {
            prompts.insert(run_id.to_owned(), prompt_id.to_owned());
        }
        None => {
            prompts.remove(run_id);
        }
    }
}

pub(crate) fn watch(run: &RuntimeProviderRun, pid: u32, call: String, started: u64, ended: u64) {
    let Some(agent) = run.agent_instance_id() else {
        return;
    };
    let Ok((identity, _)) = inspect(pid) else {
        return;
    };
    let prompt = active_prompts().get(run.id()).cloned();
    // A snapshot can repeat an already delivered event. It must not re-arm a dismissed question.
    let key = (run.id().to_owned(), pid);
    let mut entries = shells();
    if entries
        .get(&key)
        .is_some_and(|old| sampling::same_birth(&identity, &old.identity))
    {
        return;
    }
    entries.insert(
        key,
        Shell {
            room: run.session_id().into(),
            agent: agent.into(),
            run: run.id().into(),
            call,
            prompt,
            identity,
            started,
            ended,
            announced: false,
        },
    );
    drop(entries);
    super::wake_for_key(run.id());
}

pub(crate) fn hand_over() -> Vec<Shell> {
    shells().values().cloned().collect()
}

pub(crate) fn restore(list: Vec<Shell>) {
    shells().extend(
        list.into_iter()
            .map(|shell| ((shell.run.clone(), shell.identity.pid), shell)),
    );
}

pub fn announced(shell: &Shell) {
    if let Some(entry) = shells().get_mut(&(shell.run.clone(), shell.identity.pid)) {
        if sampling::same_birth(&entry.identity, &shell.identity) {
            entry.announced = true;
        }
    }
}

/// Marks a watched background shell silenced when the person chooses Keep waiting.
pub fn silence(run_id: &str, process_id: &str) {
    let Some(state) = observation_for_key(run_id) else {
        return;
    };
    let pid = state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .samples
        .iter()
        .find(|sample| sample.process_id == process_id)
        .map(|sample| sample.pid);
    if let Some(pid) = pid {
        if let Some(entry) = shells().get_mut(&(run_id.to_owned(), pid)) {
            entry.announced = true;
        }
    }
}

pub(super) fn pids_for_tree(tree: &sampling::ProcessTree) -> Vec<u32> {
    shells()
        .values()
        .filter(|shell| tree.contains_birth(&shell.identity))
        .map(|shell| shell.identity.pid)
        .collect()
}

/// A PID reported by the provider is a hint, never permission to stop a process. Require
/// a command in this run's own tree, born during this call, with the original start identity.
pub fn active(now: u64) -> Vec<ActiveShell> {
    let mut result = Vec::new();
    for shell in hand_over() {
        let pid = shell.identity.pid;
        let alive = match inspect(pid) {
            Ok((current, _)) => sampling::same_birth(&current, &shell.identity),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => continue,
        };
        if !alive {
            shells().retain(|_, entry| !sampling::same_birth(&entry.identity, &shell.identity));
            continue;
        }
        let Some(state) = observation_for_key(&shell.run) else {
            continue;
        };
        let observation = state.lock().unwrap_or_else(|e| e.into_inner());
        if pid == observation.root
            || !observation
                .owned
                .as_ref()
                .is_some_and(|owned| owned.contains_birth(&shell.identity))
        {
            continue;
        }
        let Some(sample) = observation.samples.iter().find(|sample| {
            sample.pid == pid
                && sample.sampled_at_ms.saturating_sub(sample.age_ms)
                    >= shell.started.saturating_sub(COMMAND_START_SLACK_MS)
                && sample.sampled_at_ms.saturating_sub(sample.age_ms)
                    <= shell.ended.saturating_add(COMMAND_START_SLACK_MS)
        }) else {
            continue;
        };
        let process_id = sample.process_id.clone();
        let command = still::background_command_at(
            &observation,
            pid,
            shell.started.saturating_sub(COMMAND_START_SLACK_MS),
            now,
        );
        result.push(ActiveShell {
            shell,
            process_id,
            still: command,
        });
    }
    result
}
