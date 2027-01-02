//! Codex code-mode tools (`custom_tool_call` such as `exec`, and `function_call` such as `wait`)
//! emit no `item/started` or `item/completed` app-server notifications, but Codex writes them to
//! the thread's rollout JSONL as they start and finish. Tailing only newly appended bytes keeps
//! `active_tools` and agent liveness accurate so long foreground tool calls do not trigger false
//! "Agent stalled" cards (row 818).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

use serde_json::{json, Value};

use crate::terminal::TerminalOutputKind;

use super::transcript::CodexToolTranscriptState;
use super::turn::CodexTurnTracker;
use super::CodexOutputChunk;

#[derive(Debug, Default)]
pub struct CodexRolloutTools {
    path: Option<PathBuf>,
    offset: u64,
    pending_line: Vec<u8>,
    active_calls: BTreeMap<String, String>,
    suppressed_calls: BTreeSet<String>,
}

impl CodexRolloutTools {
    pub fn bind(&mut self, path: PathBuf, initial_offset: u64) {
        self.path = Some(path);
        self.offset = initial_offset;
        self.pending_line.clear();
        self.active_calls.clear();
        self.suppressed_calls.clear();
    }

    pub fn path_and_offset(&self) -> Option<(PathBuf, u64)> {
        self.path.as_ref().map(|path| (path.clone(), self.offset))
    }

    pub fn poll(
        &mut self,
        tool_items: &BTreeMap<String, CodexToolTranscriptState>,
        turn_tracker: &mut CodexTurnTracker,
    ) -> Vec<CodexOutputChunk> {
        // Any call that app-server reported via item/started is owned by `tool_items`.
        self.drop_tool_item_owned(tool_items);
        let Some(path) = self.path.as_ref() else {
            return Vec::new();
        };
        let Ok(mut file) = File::open(path) else {
            return Vec::new();
        };
        let Ok(len) = file.metadata().map(|meta| meta.len()) else {
            return Vec::new();
        };
        if len < self.offset {
            self.offset = 0;
            self.pending_line.clear();
        }
        if len == self.offset {
            return Vec::new();
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).is_err() || buf.is_empty() {
            return Vec::new();
        }
        self.offset = self.offset.saturating_add(buf.len() as u64);
        self.pending_line.extend_from_slice(&buf);

        let mut chunks = Vec::new();
        let pending = std::mem::take(&mut self.pending_line);
        let mut start = 0;
        while let Some(rel_nl) = pending[start..].iter().position(|b| *b == b'\n') {
            let end = start + rel_nl;
            if let Ok(text) = std::str::from_utf8(&pending[start..end]) {
                self.apply_line(text, tool_items, turn_tracker, &mut chunks);
            }
            start = end + 1;
        }
        if start < pending.len() {
            self.pending_line.extend_from_slice(&pending[start..]);
        }
        chunks
    }

    pub fn finish_turn(
        &mut self,
        tool_items: &BTreeMap<String, CodexToolTranscriptState>,
        turn_tracker: &mut CodexTurnTracker,
    ) -> Vec<CodexOutputChunk> {
        let active = std::mem::take(&mut self.active_calls);
        self.suppressed_calls.clear();
        let mut chunks = Vec::new();
        for (call_id, tool) in active {
            if tool_items.contains_key(&call_id) {
                continue;
            }
            turn_tracker.note_tool_completed(&call_id);
            chunks.push(rollout_tool_chunk(&call_id, &tool, "completed"));
        }
        chunks
    }

    fn drop_tool_item_owned(&mut self, tool_items: &BTreeMap<String, CodexToolTranscriptState>) {
        self.active_calls.retain(|call_id, _| {
            if tool_items.contains_key(call_id) {
                self.suppressed_calls.insert(call_id.clone());
                false
            } else {
                true
            }
        });
    }

    fn apply_line(
        &mut self,
        line: &str,
        tool_items: &BTreeMap<String, CodexToolTranscriptState>,
        turn_tracker: &mut CodexTurnTracker,
        chunks: &mut Vec<CodexOutputChunk>,
    ) {
        if !line.contains("\"response_item\"") {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if value.get("type").and_then(Value::as_str) != Some("response_item") {
            return;
        }
        let Some(payload) = value.get("payload") else {
            return;
        };
        match payload.get("type").and_then(Value::as_str) {
            Some("custom_tool_call" | "function_call") => {
                let Some(call_id) = payload
                    .get("call_id")
                    .or_else(|| payload.get("id"))
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                else {
                    return;
                };
                if tool_items.contains_key(call_id) || self.suppressed_calls.contains(call_id) {
                    self.suppressed_calls.insert(call_id.to_string());
                    return;
                }
                let tool = payload
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .unwrap_or("tool")
                    .to_string();
                self.active_calls.insert(call_id.to_string(), tool.clone());
                turn_tracker.note_tool_started(call_id);
                chunks.push(rollout_tool_chunk(call_id, &tool, "running"));
            }
            Some("custom_tool_call_output" | "function_call_output") => {
                let Some(call_id) = payload
                    .get("call_id")
                    .or_else(|| payload.get("id"))
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                else {
                    return;
                };
                if let Some(tool) = self.active_calls.remove(call_id) {
                    if !tool_items.contains_key(call_id) {
                        turn_tracker.note_tool_completed(call_id);
                        chunks.push(rollout_tool_chunk(call_id, &tool, "completed"));
                    }
                }
            }
            _ => {}
        }
    }
}

fn rollout_tool_chunk(call_id: &str, tool: &str, status: &str) -> CodexOutputChunk {
    CodexOutputChunk {
        kind: TerminalOutputKind::ProviderTool,
        merge_key: Some(format!("codex-tool:{call_id}")),
        bytes: json!({
            "id": call_id,
            "tool": tool,
            "status": status,
        })
        .to_string()
        .into_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;

    fn append_line(path: &std::path::Path, value: Value) {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{value}").unwrap();
    }

    fn parsed(chunk: &CodexOutputChunk) -> Value {
        serde_json::from_slice(&chunk.bytes).unwrap()
    }

    #[test]
    fn code_mode_exec_and_wait_register_as_running_then_completed_tools() {
        let dir = crate::test_support::TestTempDir::new("codex-rollout-tools");
        let path = dir.path().join("rollout.jsonl");
        // History written before resume must not be replayed.
        append_line(
            &path,
            json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"old-call","name":"exec"}}),
        );
        let initial_len = std::fs::metadata(&path).unwrap().len();

        let mut rollout = CodexRolloutTools::default();
        rollout.bind(path.clone(), initial_len);
        let tool_items = BTreeMap::new();
        let mut tracker = CodexTurnTracker::default();
        assert!(rollout.poll(&tool_items, &mut tracker).is_empty());

        append_line(
            &path,
            json!({"type":"response_item","payload":{"type":"custom_tool_call","call_id":"call-exec-1","name":"exec","input":"sleep 700"}}),
        );
        let started = rollout.poll(&tool_items, &mut tracker);
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].kind, TerminalOutputKind::ProviderTool);
        assert_eq!(
            parsed(&started[0]),
            json!({"id":"call-exec-1","tool":"exec","status":"running"})
        );
        assert_eq!(tracker.active_tool_count(), 1);
        // Row 3125: its own commands stay untold, so a hung one must still be looked for.
        let mut prompt = crate::app::ActivePromptState::default();
        prompt.observe_provider_tool(None, &started[0].bytes);
        assert_eq!(prompt.open_tools().unwrap().len(), 1);

        append_line(
            &path,
            json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"call-exec-1","output":"Script running with cell ID 1"}}),
        );
        append_line(
            &path,
            json!({"type":"response_item","payload":{"type":"function_call","call_id":"call-wait-2","name":"wait","arguments":"{\"cell_id\":\"1\"}"}}),
        );
        let transitioned = rollout.poll(&tool_items, &mut tracker);
        assert_eq!(transitioned.len(), 2);
        assert_eq!(
            parsed(&transitioned[0]),
            json!({"id":"call-exec-1","tool":"exec","status":"completed"})
        );
        assert_eq!(
            parsed(&transitioned[1]),
            json!({"id":"call-wait-2","tool":"wait","status":"running"})
        );
        assert_eq!(tracker.active_tool_count(), 1);

        append_line(
            &path,
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call-wait-2","output":"Script completed"}}),
        );
        let finished = rollout.poll(&tool_items, &mut tracker);
        assert_eq!(finished.len(), 1);
        assert_eq!(
            parsed(&finished[0]),
            json!({"id":"call-wait-2","tool":"wait","status":"completed"})
        );
        assert_eq!(tracker.active_tool_count(), 0);
    }

    #[test]
    fn app_server_owned_tool_items_are_never_duplicated() {
        let dir = crate::test_support::TestTempDir::new("codex-rollout-dedupe");
        let path = dir.path().join("rollout.jsonl");
        let mut rollout = CodexRolloutTools::default();
        rollout.bind(path.clone(), 0);
        let mut tool_items = BTreeMap::new();
        tool_items.insert(
            "call-cmd-1".into(),
            CodexToolTranscriptState::new(
                json!({"id":"call-cmd-1","type":"commandExecution","status":"inProgress"}),
                1,
            ),
        );
        let mut tracker = CodexTurnTracker::default();
        append_line(
            &path,
            json!({"type":"response_item","payload":{"type":"function_call","call_id":"call-cmd-1","name":"shell_command"}}),
        );
        append_line(
            &path,
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call-cmd-1","output":"ok"}}),
        );
        assert!(rollout.poll(&tool_items, &mut tracker).is_empty());
    }

    #[test]
    fn partial_lines_buffer_until_newline_and_finish_turn_closes_open_calls() {
        let dir = crate::test_support::TestTempDir::new("codex-rollout-partial");
        let path = dir.path().join("rollout.jsonl");
        let mut rollout = CodexRolloutTools::default();
        rollout.bind(path.clone(), 0);
        let tool_items = BTreeMap::new();
        let mut tracker = CodexTurnTracker::default();

        let full = json!({"type":"response_item","payload":{"type":"function_call","call_id":"call-split","name":"wait"}}).to_string();
        let (head, tail) = full.split_at(full.len() / 2);
        std::fs::write(&path, head).unwrap();
        assert!(rollout.poll(&tool_items, &mut tracker).is_empty());

        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "{tail}").unwrap();
        let started = rollout.poll(&tool_items, &mut tracker);
        assert_eq!(started.len(), 1);
        assert_eq!(parsed(&started[0])["status"], "running");

        let closed = rollout.finish_turn(&tool_items, &mut tracker);
        assert_eq!(closed.len(), 1);
        assert_eq!(parsed(&closed[0])["status"], "completed");
        assert_eq!(tracker.active_tool_count(), 0);
    }

    #[test]
    fn rollout_wait_tool_keeps_agent_liveness_non_stalled_past_ten_minutes() {
        use crate::runtime::projection::{
            AgentLiveness, AgentRuntimeStatus, AgentWaitKind, STALLED_AFTER_MS,
        };

        let dir = crate::test_support::TestTempDir::new("codex-rollout-liveness");
        let path = dir.path().join("rollout.jsonl");
        let mut rollout = CodexRolloutTools::default();
        rollout.bind(path.clone(), 0);
        let tool_items = BTreeMap::new();
        let mut tracker = CodexTurnTracker::default();

        append_line(
            &path,
            json!({"type":"response_item","payload":{"type":"function_call","call_id":"call-wait-long","name":"wait","arguments":"{\"cell_id\":\"1\",\"yield_time_ms\":760000}"}}),
        );
        let mut prompt_state = crate::app::ActivePromptState::default();
        for chunk in rollout.poll(&tool_items, &mut tracker) {
            prompt_state.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
        }
        assert!(prompt_state.active_tools.contains_key("call-wait-long"));

        let started_ms = 1_000_000;
        let after_eleven_min = started_ms + STALLED_AFTER_MS + 60_000;
        let running_tool = prompt_state
            .active_tools
            .values()
            .next()
            .and_then(|chunk| serde_json::from_slice::<Value>(&chunk.bytes).ok())
            .and_then(|val| val.get("tool").and_then(Value::as_str).map(str::to_owned))
            .map(|name| (name, started_ms));
        assert_eq!(running_tool.as_ref().map(|(n, _)| n.as_str()), Some("wait"));

        let liveness = AgentLiveness::of_provider(
            &AgentRuntimeStatus::Working,
            Some(started_ms),
            Some(started_ms),
            running_tool,
            after_eleven_min,
        );
        assert!(!liveness.stalled, "foreground wait tool must not stall");
        assert_eq!(
            liveness.waiting_on.as_ref().map(|w| w.kind),
            Some(AgentWaitKind::Tool)
        );

        // Once the tool completes and no tool is running, prolonged silence still stalls.
        append_line(
            &path,
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call-wait-long","output":"Script completed"}}),
        );
        for chunk in rollout.poll(&tool_items, &mut tracker) {
            prompt_state.observe_provider_tool(chunk.merge_key.as_deref(), &chunk.bytes);
        }
        assert!(prompt_state.active_tools.is_empty());

        let silent_liveness = AgentLiveness::of_provider(
            &AgentRuntimeStatus::Working,
            Some(started_ms),
            Some(started_ms),
            None,
            after_eleven_min,
        );
        assert!(
            silent_liveness.stalled,
            "silent provider without tool must still stall"
        );
        assert_eq!(
            silent_liveness.waiting_on.as_ref().map(|w| w.kind),
            Some(AgentWaitKind::Provider)
        );
    }
}
