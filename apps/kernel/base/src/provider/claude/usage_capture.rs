use std::fs;
use std::path::{Path, PathBuf};

use crate::error::DaemonError;

use super::mcp_config::ClaudeRuntimeFilesRoot;

pub struct ClaudeUsageCapture {
    usage_file: PathBuf,
    handler_file: PathBuf,
}

impl ClaudeUsageCapture {
    pub fn usage_file(&self) -> &Path {
        &self.usage_file
    }

    pub fn command(&self) -> String {
        self.command_in(
            self.usage_file.parent().unwrap_or_else(|| Path::new("")),
            &claude_hook_node_command(),
        )
    }

    pub fn command_in(&self, root: &Path, node_command: &str) -> String {
        let usage_file = self
            .usage_file
            .file_name()
            .map(|name| root.join(name))
            .unwrap_or_else(|| self.usage_file.clone());
        let handler_file = self
            .handler_file
            .file_name()
            .map(|name| root.join(name))
            .unwrap_or_else(|| self.handler_file.clone());
        format!(
            "CHARIOX_CLAUDE_USAGE_FILE={} {} {}",
            shell_quote_path(&usage_file),
            node_command,
            shell_quote_path(&handler_file),
        )
    }
}

pub fn claude_hook_node_command() -> String {
    hook_node().map_or_else(|| "node".to_string(), |path| shell_quote_path(&path))
}

/// The Node program Claude's hooks run; none when only the PATH names one.
pub fn hook_node() -> Option<PathBuf> {
    match chariox_app_runtime::worker_process::node::NodeRuntime::trusted_node_candidates_for_kernel(
    ) {
        Ok(chariox_app_runtime::worker_process::node::NodeCandidateSource::Explicit(path)) => {
            Some(path)
        }
        Ok(chariox_app_runtime::worker_process::node::NodeCandidateSource::Discovered(
            candidates,
        )) => candidates.into_iter().next(),
        Err(_) => None,
    }
}

pub fn shell_quote_path(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

pub fn materialize_claude_usage_capture(
    root: &ClaudeRuntimeFilesRoot,
) -> Result<ClaudeUsageCapture, DaemonError> {
    let usage_file = root.path().join("usage.json");
    let handler_file = root.path().join("usage-handler.mjs");
    fs::write(&usage_file, "").map_err(|error| DaemonError::LocalTransport {
        operation: "prepare claude usage file",
        message: error.to_string(),
    })?;
    fs::write(&handler_file, CLAUDE_USAGE_HANDLER).map_err(|error| {
        DaemonError::LocalTransport {
            operation: "prepare claude usage handler",
            message: error.to_string(),
        }
    })?;
    Ok(ClaudeUsageCapture {
        usage_file,
        handler_file,
    })
}

const CLAUDE_USAGE_HANDLER: &str = r#"#!/usr/bin/env node
import { readFileSync, renameSync, writeFileSync } from "node:fs"

function publish(target, contents) {
  const temporary = `${target}.${process.pid}.tmp`
  writeFileSync(temporary, contents)
  renameSync(temporary, target)
}

const chunks = []
for await (const chunk of process.stdin) chunks.push(chunk)
const raw = Buffer.concat(chunks).toString("utf8").trim()

try {
  const input = raw ? JSON.parse(raw) : {}
  const usageFile = process.env.CHARIOX_CLAUDE_USAGE_FILE
  if (usageFile && (input.rate_limits || input.context_window)) publish(usageFile, JSON.stringify(input))
  // A provider terminal (docs/PROTOCOL.md section 3.3.2.1): report the model and effort
  // Claude runs with, and show the agent pane's status lines the kernel wrote.
  const modelFile = process.env.CHARIOX_CLAUDE_TERMINAL_MODEL_FILE
  if (modelFile && typeof input.model?.id === "string") {
    publish(modelFile, JSON.stringify({ model: input.model.id, effort: input.effort?.level ?? null }))
  }
} catch {}
const statusFile = process.env.CHARIOX_CLAUDE_PANE_STATUS_FILE
if (statusFile) {
  try { process.stdout.write(readFileSync(statusFile, "utf8")) } catch {}
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provusage_claude_status_line_captures_context_without_rate_limits() {
        use std::io::Write;
        let worktree = crate::test_support::TestWorktree::new("claude-context-capture");
        let handler = worktree.path().join("capture.mjs");
        let output = worktree.path().join("usage.json");
        fs::write(&handler, CLAUDE_USAGE_HANDLER).unwrap();
        let mut child = crate::process_spawn::command("node")
            .arg(&handler)
            .env("CHARIOX_CLAUDE_USAGE_FILE", &output)
            .env("NODE_OPTIONS", "--max-old-space-size=4096")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let payload = serde_json::json!({ "context_window": { "context_window_size": 200000, "current_usage": { "input_tokens": 500, "cache_read_input_tokens": 1500 } } });
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
        assert!(output.exists(), "the official status-line context must be captured even when the provider omits account limits");
        let captured: serde_json::Value =
            serde_json::from_slice(&fs::read(&output).unwrap()).unwrap();
        assert_eq!(captured, payload);
    }

    #[test]
    fn status_line_paths_are_single_quoted_for_the_shell() {
        assert_eq!(
            shell_quote_path(Path::new("/tmp/a'b$(`unsafe`)")),
            "'/tmp/a'\\''b$(`unsafe`)'"
        );
    }

    #[cfg(unix)]
    #[test]
    fn usage_capture_command_runs_under_empty_path_with_resolved_node_binary() {
        use std::io::Write;
        let root = super::super::mcp_config::create_claude_runtime_files_root().unwrap();
        let capture = materialize_claude_usage_capture(&root).unwrap();
        let command = capture.command();
        let mut child = crate::process_spawn::command("/bin/sh")
            .arg("-c")
            .arg(&command)
            .env("PATH", "/nonexistent")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let payload = serde_json::json!({ "context_window": { "context_window_size": 200000 } });
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "usage hook must resolve Node outside /bin/sh PATH (cmd={command}, stderr={})",
            String::from_utf8_lossy(&output.stderr)
        );
        let captured: serde_json::Value =
            serde_json::from_slice(&fs::read(capture.usage_file()).unwrap()).unwrap();
        assert_eq!(captured, payload);
    }
}
