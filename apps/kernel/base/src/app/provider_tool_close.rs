// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! A provider tool row still open when its run ends abnormally would show as
//! running forever: the provider that owned it is gone and will not close it.
use crate::app::prompt_activity::{
    provider_tool_phase, provider_tool_record_status, ProviderToolPhase,
};
use crate::app::DaemonApp;
use crate::error::DaemonError;
use crate::history::SessionHistoryEntry;
use crate::terminal::TerminalOutputKind;

/// How an abnormal run end reads on the tool rows it leaves open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderToolEnding {
    Cancelled,
    Failed,
}

impl ProviderToolEnding {
    fn status(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Failed => "error",
        }
    }
}

/// A row that ends one open tool: its merge key and JSON bytes.
pub type EndedProviderToolRow = (Option<String>, Vec<u8>);

/// The latest record with a known status of every tool in `entries` (one
/// run's tool rows, oldest first), with the merge key its rows carry.
fn latest_provider_tool_records(
    entries: Vec<SessionHistoryEntry>,
) -> std::collections::BTreeMap<String, (Option<String>, serde_json::Map<String, serde_json::Value>)>
{
    let mut latest = std::collections::BTreeMap::new();
    for entry in entries {
        let Ok(serde_json::Value::Object(record)) =
            serde_json::from_str::<serde_json::Value>(&entry.text)
        else {
            continue;
        };
        let Some(key) = entry.merge_key.clone().or_else(|| {
            record
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        }) else {
            continue;
        };
        if provider_tool_record_status(&record)
            .as_deref()
            .and_then(provider_tool_phase)
            .is_none()
        {
            continue;
        }
        latest.insert(key, (entry.merge_key, record));
    }
    latest
}

/// A command the provider left running in the background whose end nobody
/// has reported yet.
fn is_running_background_record(record: &serde_json::Map<String, serde_json::Value>) -> bool {
    record.get("background") == Some(&serde_json::Value::Bool(true))
        && record
            .get("finished_at_ms")
            .is_some_and(serde_json::Value::is_null)
}

/// Antigravity ACP marks background launches (`run_command`, `invoke_subagent`, `schedule`,
/// `run_workflow`, `swarm add`) as `ephemeral_background: true` because ACP never sends a later
/// `tool_call_update` with `finished_at_ms`. Those entries only suppress in-turn stall detection
/// while `session/prompt` stays open and must not block cross-turn retirement or child settlement.
fn is_ephemeral_background_record(record: &serde_json::Map<String, serde_json::Value>) -> bool {
    record.get("ephemeral_background") == Some(&serde_json::Value::Bool(true))
}

/// The merge key prefix and tool name of the kernel's row for an agent wait (`chariox.events.yield`).
/// A wait is kernel-owned and outlives any single provider run, so it is neither a provider
/// background command nor closed when a provider run ends.
pub const WAIT_ROW_KEY_PREFIX: &str = "wait:";
pub const WAIT_TOOL_NAME: &str = "chariox.wait";

fn is_kernel_wait_record(
    merge_key: Option<&str>,
    record: &serde_json::Map<String, serde_json::Value>,
) -> bool {
    merge_key.is_some_and(|key| key.starts_with(WAIT_ROW_KEY_PREFIX))
        || record.get("tool").and_then(serde_json::Value::as_str) == Some(WAIT_TOOL_NAME)
}

/// What a run's background commands are doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundCalls {
    /// The run launched none.
    None,
    /// At least one has not reported its end.
    Running,
    /// Every one ended; `last_ended_at_ms` is when the last of them did.
    Ended { last_ended_at_ms: u64 },
}

/// Whether output is the provider doing work, not the report that a background call ended.
pub fn is_work_of_a_turn(kind: &TerminalOutputKind, bytes: &[u8]) -> bool {
    if *kind != TerminalOutputKind::ProviderTool {
        return true;
    }
    serde_json::from_slice::<serde_json::Value>(bytes)
        .map_or(true, |tool| tool.get("background") != Some(&true.into()))
}

/// The ids of the background calls whose end `chunks` report.
pub fn ended_background_call_ids(
    chunks: &[crate::provider::ProviderPromptChunk],
) -> std::collections::BTreeSet<String> {
    chunks
        .iter()
        .filter(|chunk| chunk.kind == TerminalOutputKind::ProviderTool)
        .filter_map(|chunk| {
            serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&chunk.bytes)
                .ok()
                .map(|record| (chunk.merge_key.as_deref(), record))
        })
        .filter(|(merge_key, record)| {
            record.get("background") == Some(&serde_json::Value::Bool(true))
                && !is_ephemeral_background_record(record)
                && !is_kernel_wait_record(*merge_key, record)
                && !is_running_background_record(record)
        })
        .filter_map(|(_, record)| {
            record
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

/// The state of every background command in `entries` (one run's tool rows, oldest first).
pub fn background_calls(entries: Vec<SessionHistoryEntry>) -> BackgroundCalls {
    let mut calls = BackgroundCalls::None;
    for (merge_key, record) in latest_provider_tool_records(entries).into_values() {
        if record.get("background") != Some(&serde_json::Value::Bool(true))
            || is_ephemeral_background_record(&record)
            || is_kernel_wait_record(merge_key.as_deref(), &record)
        {
            continue;
        }
        if is_running_background_record(&record) {
            return BackgroundCalls::Running;
        }
        let ended_at_ms = record
            .get("finished_at_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_default();
        calls = match calls {
            BackgroundCalls::Ended { last_ended_at_ms } => BackgroundCalls::Ended {
                last_ended_at_ms: last_ended_at_ms.max(ended_at_ms),
            },
            _ => BackgroundCalls::Ended {
                last_ended_at_ms: ended_at_ms,
            },
        };
    }
    calls
}

fn ended_row(
    merge_key: Option<String>,
    record: serde_json::Map<String, serde_json::Value>,
) -> EndedProviderToolRow {
    (
        merge_key,
        serde_json::Value::Object(record).to_string().into_bytes(),
    )
}

/// For every tool in `entries` (one run's tool rows, oldest first) whose latest
/// status is still open, the same row with the same id and merge key, ended.
/// A background command among them ended with it.
/// The merge key prefix of the kernel's row of a job (`chariox.jobs.run`) in its agent's transcript.
pub const JOB_ROW_KEY_PREFIX: &str = "job:";

pub fn ended_open_provider_tool_rows(
    entries: Vec<SessionHistoryEntry>,
    ending: ProviderToolEnding,
) -> Vec<EndedProviderToolRow> {
    let ended_at_ms = crate::session::unix_epoch_ms();
    latest_provider_tool_records(entries)
        .into_values()
        // A job's row and a kernel wait row outlive the provider run that started them.
        .filter(|(merge_key, record)| {
            !merge_key
                .as_deref()
                .is_some_and(|key| key.starts_with(JOB_ROW_KEY_PREFIX))
                && !is_kernel_wait_record(merge_key.as_deref(), record)
        })
        .filter(|(_, record)| {
            provider_tool_record_status(record)
                .as_deref()
                .and_then(provider_tool_phase)
                == Some(ProviderToolPhase::Open)
        })
        .map(|(merge_key, mut record)| {
            record.insert("status".to_string(), ending.status().into());
            if let Some(serde_json::Value::Object(state)) = record.get_mut("state") {
                state.insert("status".to_string(), ending.status().into());
            }
            if is_running_background_record(&record) {
                record.insert("finished_at_ms".to_string(), ended_at_ms.into());
            }
            ended_row(merge_key, record)
        })
        .collect()
}

pub const FOREGROUND_COMMAND_RESTART_REASON: &str =
    "The kernel restarted while this command was running. The exit status was not reported.";

pub fn interrupted_foreground_provider_tool_rows(
    entries: Vec<SessionHistoryEntry>,
) -> Vec<EndedProviderToolRow> {
    latest_provider_tool_records(entries)
        .into_values()
        .filter(|(_, record)| {
            record
                .get("tool")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|name| name.eq_ignore_ascii_case("bash"))
                && record.get("background") != Some(&true.into())
                && provider_tool_record_status(record)
                    .as_deref()
                    .and_then(provider_tool_phase)
                    == Some(ProviderToolPhase::Open)
        })
        .map(|(merge_key, mut record)| {
            record.insert("status".into(), ProviderToolEnding::Failed.status().into());
            record.insert("error".into(), FOREGROUND_COMMAND_RESTART_REASON.into());
            record.insert(
                "finished_at_ms".into(),
                crate::session::unix_epoch_ms().into(),
            );
            ended_row(merge_key, record)
        })
        .collect()
}

/// The run's provider process is gone, so every background command it still
/// ran ended no later than `ended_at_ms`, the moment the kernel learned it.
/// One still open reads as cancelled: nobody reported how it ended.
pub fn ended_background_provider_tool_rows(
    entries: Vec<SessionHistoryEntry>,
    ended_at_ms: u64,
) -> Vec<EndedProviderToolRow> {
    latest_provider_tool_records(entries)
        .into_values()
        .filter(|(merge_key, record)| {
            is_running_background_record(record)
                && !is_kernel_wait_record(merge_key.as_deref(), record)
        })
        .map(|(merge_key, mut record)| {
            record.insert("finished_at_ms".to_string(), ended_at_ms.into());
            let open = provider_tool_record_status(&record)
                .as_deref()
                .and_then(provider_tool_phase)
                == Some(ProviderToolPhase::Open);
            if open {
                record.insert(
                    "status".to_string(),
                    ProviderToolEnding::Cancelled.status().into(),
                );
            }
            ended_row(merge_key, record)
        })
        .collect()
}

impl DaemonApp {
    pub fn end_open_provider_tools(
        &mut self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        ending: ProviderToolEnding,
    ) -> Result<(), DaemonError> {
        let rows = ended_open_provider_tool_rows(
            self.operational_history
                .load_provider_tool_entries_for_run(session_id, provider_run_id)?,
            ending,
        );
        let recipients = self.attachments.list_session_attachment_ids(session_id);
        for (merge_key, bytes) in rows {
            self.fan_out_output_for_agent(
                session_id,
                provider_run_id,
                Some(agent_id),
                TerminalOutputKind::ProviderTool,
                merge_key,
                recipients.clone(),
                &bytes,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_rows(snapshots: &[serde_json::Value]) -> Vec<SessionHistoryEntry> {
        snapshots
            .iter()
            .map(|snapshot| {
                SessionHistoryEntry::provider_output(
                    "session",
                    "run",
                    Some("agent"),
                    TerminalOutputKind::ProviderTool,
                    snapshot["id"].as_str().map(str::to_string),
                    snapshot.to_string(),
                )
            })
            .collect()
    }

    fn ended(rows: Vec<EndedProviderToolRow>) -> Vec<serde_json::Value> {
        rows.into_iter()
            .map(|(_, bytes)| serde_json::from_slice(&bytes).unwrap())
            .collect()
    }

    #[test]
    fn background_calls_tell_running_from_ended_by_the_latest_row_of_each() {
        let launched = |id: &str, finished: serde_json::Value| serde_json::json!({"id":id,"tool":"Bash","status":"completed","started_at_ms":1,"background":true,"finished_at_ms":finished});
        let foreground =
            serde_json::json!({"id":"fg","tool":"Read","status":"completed","started_at_ms":1});
        assert_eq!(
            background_calls(tool_rows(std::slice::from_ref(&foreground))),
            BackgroundCalls::None
        );
        assert_eq!(
            background_calls(tool_rows(&[
                foreground.clone(),
                launched("a", serde_json::Value::Null)
            ])),
            BackgroundCalls::Running
        );
        // The end of the same call replaces its running row.
        assert_eq!(
            background_calls(tool_rows(&[
                launched("a", serde_json::Value::Null),
                launched("a", 9.into()),
                launched("b", 7.into()),
            ])),
            BackgroundCalls::Ended {
                last_ended_at_ms: 9
            }
        );
        // One that still runs outweighs the ones that ended.
        assert_eq!(
            background_calls(tool_rows(&[
                launched("a", 9.into()),
                launched("b", serde_json::Value::Null)
            ])),
            BackgroundCalls::Running
        );
    }

    #[test]
    fn ephemeral_background_calls_do_not_block_cross_turn_background_calls() {
        let ephemeral = serde_json::json!({
            "id": "call_1",
            "tool": "run_command",
            "status": "completed",
            "started_at_ms": 1,
            "background": true,
            "ephemeral_background": true,
            "finished_at_ms": null
        });
        let real_running = serde_json::json!({
            "id": "toolu_bg",
            "tool": "Bash",
            "status": "completed",
            "started_at_ms": 2,
            "background": true,
            "finished_at_ms": null
        });
        assert_eq!(
            background_calls(tool_rows(std::slice::from_ref(&ephemeral))),
            BackgroundCalls::None,
            "ephemeral Antigravity background launches never emit finished_at_ms and must not stick Running"
        );
        assert_eq!(
            background_calls(tool_rows(&[ephemeral, real_running])),
            BackgroundCalls::Running,
            "real non-ephemeral background commands still report Running until finished_at_ms arrives"
        );
    }

    #[test]
    fn a_cancelled_turn_leaves_the_row_of_a_job_that_still_runs() {
        let rows = tool_rows(&[
            serde_json::json!({"id":"job:job-1","tool":"chariox.jobs.run","status":"running","started_at_ms":1}),
            serde_json::json!({"id":"call","tool":"Bash","status":"running"}),
        ]);
        let ended = ended(ended_open_provider_tool_rows(
            rows,
            ProviderToolEnding::Cancelled,
        ));
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert_eq!(ended[0]["id"], "call");
    }

    #[test]
    fn restart_ends_a_foreground_command_without_fabricating_its_exit_code() {
        let rows = tool_rows(&[
            serde_json::json!({"id":"interrupted","tool":"Bash","status":"running"}),
            serde_json::json!({"id":"finished","tool":"bash","status":"running"}),
            serde_json::json!({"id":"finished","tool":"bash","status":"completed","output":"done"}),
            serde_json::json!({"id":"background","tool":"Bash","status":"running","background":true}),
            serde_json::json!({"id":"read","tool":"Read","status":"running"}),
        ]);
        let ended = ended(interrupted_foreground_provider_tool_rows(rows));
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert_eq!(ended[0]["id"], "interrupted");
        assert_eq!(ended[0]["status"], "error");
        assert_eq!(ended[0]["error"], FOREGROUND_COMMAND_RESTART_REASON);
        assert!(ended[0].get("exit_code").is_none());
    }

    #[test]
    fn a_gone_process_ends_only_the_background_commands_still_running() {
        let rows = tool_rows(&[
            serde_json::json!({"id":"fg","tool":"Read","status":"completed","started_at_ms":1}),
            serde_json::json!({"id":"claude","tool":"Bash","status":"running","started_at_ms":1,"background":true,"finished_at_ms":null}),
            serde_json::json!({"id":"claude","tool":"Bash","status":"completed","started_at_ms":1,"background":true,"finished_at_ms":null}),
            serde_json::json!({"id":"codex","tool":"bash","status":"running","started_at_ms":2,"background":true,"finished_at_ms":null}),
            serde_json::json!({"id":"done","tool":"Bash","status":"completed","started_at_ms":3,"background":true,"finished_at_ms":9}),
        ]);
        let ended = ended(ended_background_provider_tool_rows(rows, 50));
        assert_eq!(ended.len(), 2, "{ended:?}");
        assert_eq!(ended[0]["id"], "claude");
        assert_eq!(ended[0]["status"], "completed");
        assert_eq!(ended[0]["finished_at_ms"], 50);
        assert_eq!(ended[1]["id"], "codex");
        assert_eq!(ended[1]["status"], "cancelled");
        assert_eq!(ended[1]["finished_at_ms"], 50);
        assert_eq!(ended[1]["started_at_ms"], 2);
    }

    #[test]
    fn an_abnormal_run_end_also_ends_an_open_background_command() {
        let rows = tool_rows(&[
            serde_json::json!({"id":"codex","tool":"bash","status":"running","started_at_ms":2,"background":true,"finished_at_ms":null}),
            serde_json::json!({"id":"open","tool":"bash","status":"running","started_at_ms":3}),
        ]);
        let ended = ended(ended_open_provider_tool_rows(
            rows,
            ProviderToolEnding::Cancelled,
        ));
        assert_eq!(ended[0]["status"], "cancelled");
        assert!(ended[0]["finished_at_ms"].as_u64().unwrap() > 2);
        assert_eq!(ended[1]["status"], "cancelled");
        assert!(ended[1].get("finished_at_ms").is_none());
    }
    use crate::app::RemoteLeaseRuntime;
    use crate::config::DaemonConfig;
    use crate::git_observer::CompletedTurnSettlementStatus;

    struct RunningTool {
        app: DaemonApp,
        session_id: String,
        agent_id: String,
        run_id: String,
    }

    /// A turn with one tool still running and one already completed.
    fn turn_with_a_running_tool() -> RunningTool {
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let mut app = DaemonApp::bootstrap(config).expect("daemon should bootstrap");
        let lease = RemoteLeaseRuntime::new(&mut app)
            .create_execution_lease("home-kernel", "session-1", "agent-home-1", false, "user")
            .expect("execution lease should be created");
        let leased = RemoteLeaseRuntime::new(&mut app)
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent should be created");
        let (run_id, _) = RemoteLeaseRuntime::new(&mut app)
            .submit_leased_prompt(&leased.id, "run a long command\n", Vec::new())
            .expect("prompt should start");
        for (id, status) in [("call-1", "inProgress"), ("call-2", "completed")] {
            let row = serde_json::json!({
                "id": id, "type": "commandExecution", "command": "sleep 600", "status": status,
            });
            app.fan_out_output_for_agent(
                &leased.backing_session_id,
                &run_id,
                Some(&leased.backing_agent_id),
                TerminalOutputKind::ProviderTool,
                Some(id.to_string()),
                vec![leased.backing_attachment_id.clone()],
                row.to_string().as_bytes(),
            );
        }
        RunningTool {
            app,
            session_id: leased.backing_session_id,
            agent_id: leased.backing_agent_id,
            run_id,
        }
    }

    fn tool_statuses(turn: &RunningTool) -> Vec<(String, String)> {
        turn.app
            .operational_history
            .load_provider_tool_entries_for_run(&turn.session_id, &turn.run_id)
            .expect("tool rows should load")
            .into_iter()
            .map(|entry| {
                let row: serde_json::Value = serde_json::from_str(&entry.text).unwrap();
                (
                    row["id"].as_str().unwrap().to_string(),
                    row["status"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn end_turn(turn: &mut RunningTool, status: CompletedTurnSettlementStatus) {
        crate::app::KernelAgentService::new(&mut turn.app)
            .complete_active_prompt_for_kernel(
                &turn.session_id,
                &turn.agent_id,
                Some(&turn.run_id),
                None,
                status,
                None,
                None,
            )
            .expect("the turn should settle");
    }

    // MP-08 / MP-10 A10: a tool that was running when its run failed stayed
    // RUNNING on every client, because nothing closed its row.
    #[test]
    fn a_failed_run_ends_its_running_tool_rows() {
        let mut turn = turn_with_a_running_tool();
        end_turn(&mut turn, CompletedTurnSettlementStatus::Failed);
        assert_eq!(
            tool_statuses(&turn),
            [
                ("call-1".to_string(), "inProgress".to_string()),
                ("call-2".to_string(), "completed".to_string()),
                ("call-1".to_string(), "error".to_string()),
            ],
            "only the open tool gets an ending row"
        );
    }

    #[test]
    fn a_cancelled_run_ends_its_running_tool_rows_as_cancelled() {
        let mut turn = turn_with_a_running_tool();
        end_turn(&mut turn, CompletedTurnSettlementStatus::Cancelled);
        assert_eq!(
            tool_statuses(&turn).last(),
            Some(&("call-1".to_string(), "cancelled".to_string()))
        );
    }

    #[test]
    fn a_completed_run_leaves_its_tool_rows_alone() {
        let mut turn = turn_with_a_running_tool();
        end_turn(&mut turn, CompletedTurnSettlementStatus::Completed);
        assert_eq!(tool_statuses(&turn).len(), 2);
    }

    #[test]
    fn kernel_wait_rows_are_not_background_commands_and_survive_run_end() {
        let wait_row = serde_json::json!({
            "id": "wait:task-1:100",
            "tool": "chariox.wait",
            "work_id": "task-1",
            "status": "running",
            "background": true,
            "input": {"reason": "waiting on wake"},
            "started_at_ms": 100,
            "finished_at_ms": null
        });
        let wait_without_prefix = serde_json::json!({
            "id": "custom-wait-id",
            "tool": "chariox.wait",
            "status": "running",
            "background": true,
            "started_at_ms": 101,
            "finished_at_ms": null
        });
        let real_running_bash = serde_json::json!({
            "id": "bash-bg-1",
            "tool": "Bash",
            "status": "running",
            "started_at_ms": 200,
            "background": true,
            "finished_at_ms": null
        });
        let real_ended_bash = serde_json::json!({
            "id": "bash-bg-2",
            "tool": "Bash",
            "status": "completed",
            "started_at_ms": 150,
            "background": true,
            "finished_at_ms": 250
        });

        assert_eq!(
            background_calls(tool_rows(&[wait_row.clone(), wait_without_prefix.clone()])),
            BackgroundCalls::None,
            "kernel wait rows must not look like running provider background commands"
        );
        assert_eq!(
            background_calls(tool_rows(&[wait_row.clone(), real_ended_bash.clone()])),
            BackgroundCalls::Ended {
                last_ended_at_ms: 250
            },
            "kernel wait rows must not mask ended provider background commands"
        );
        assert_eq!(
            background_calls(tool_rows(&[wait_row.clone(), real_running_bash.clone()])),
            BackgroundCalls::Running,
            "real running provider background commands must still report Running"
        );

        let closed_open = ended(ended_open_provider_tool_rows(
            tool_rows(&[
                wait_row.clone(),
                wait_without_prefix.clone(),
                real_running_bash.clone(),
            ]),
            ProviderToolEnding::Cancelled,
        ));
        assert_eq!(closed_open.len(), 1, "{closed_open:?}");
        assert_eq!(closed_open[0]["id"], "bash-bg-1");
        assert_eq!(closed_open[0]["status"], "cancelled");

        let closed_bg = ended(ended_background_provider_tool_rows(
            tool_rows(&[wait_row, wait_without_prefix, real_running_bash]),
            500,
        ));
        assert_eq!(closed_bg.len(), 1, "{closed_bg:?}");
        assert_eq!(closed_bg[0]["id"], "bash-bg-1");
        assert_eq!(closed_bg[0]["status"], "cancelled");
        assert_eq!(closed_bg[0]["finished_at_ms"], 500);
    }
}
