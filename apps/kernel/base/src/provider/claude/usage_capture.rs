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

    #[cfg(test)]
    pub fn command(&self) -> Result<String, DaemonError> {
        let node = resolve_hook_node()?;
        Ok(self.command_in(
            self.usage_file.parent().unwrap_or_else(|| Path::new("")),
            &claude_hook_node_command_for(&node),
        ))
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

pub fn claude_hook_node_command_for(node: &Path) -> String {
    shell_quote_path(node)
}

#[cfg(test)]
pub fn claude_hook_node_command() -> Result<String, DaemonError> {
    resolve_hook_node().map(|path| claude_hook_node_command_for(&path))
}

/// Resolves the trusted native Node.js (>= 22) executable Claude's hooks run.
/// Never falls back silently to bare `"node"`.
pub fn resolve_hook_node() -> Result<PathBuf, DaemonError> {
    let configured = std::env::var_os("CHARIOX_NODE_BIN")
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    match chariox_app_runtime::worker_process::node::NodeRuntime::resolve_supported_node_for_kernel(
    ) {
        Ok(path) => Ok(path),
        Err(_) if configured => Err(DaemonError::LocalTransport {
            operation: "resolve claude hook node",
            message: "CHARIOX_NODE_BIN points to a Node.js that is missing, older than 22, untrusted, or a wrapper script. Point CHARIOX_NODE_BIN to a real Node.js 22 or newer binary or unset it, then restart Chariox.".into(),
        }),
        Err(_) => Err(DaemonError::LocalTransport {
            operation: "resolve claude hook node",
            message: "This machine has no Node.js 22 or newer that Chariox can use for Claude hooks. Run Chariox Setup's repair on this machine (Setup brings its own) or install Node.js 22 or newer, then restart Chariox.".into(),
        }),
    }
}

/// The Node.js (>= 22) program Claude's hooks run; none when no trusted Node >= 22 is found.
pub fn hook_node() -> Option<PathBuf> {
    resolve_hook_node().ok()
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
        let command = capture.command().unwrap();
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

    #[cfg(unix)]
    fn compile_native_node_stub(dir: &Path, name: &str, c_source: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let src = dir.join(format!("{name}.c"));
        let bin = dir.join(name);
        fs::write(&src, c_source).unwrap();
        let compiler = std::env::var_os("CC").unwrap_or_else(|| std::ffi::OsString::from("cc"));
        let status = std::process::Command::new(compiler)
            .args(["-O0", "-o"])
            .arg(&bin)
            .arg(&src)
            .status()
            .expect("cc must be available to compile native test stub");
        let _ = fs::remove_file(&src);
        assert!(status.success(), "cc failed compiling test stub {name}");
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }

    #[cfg(unix)]
    #[test]
    fn row3110_hook_node_skips_node_20_in_front_of_node_24() {
        use std::os::unix::fs::PermissionsExt;
        crate::test_support::isolated_env_test!();

        let dir = crate::test_support::TestTempDir::new("chariox-r3110-hook-node");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let script_dir = dir.path().join("bin-script");
        let node20_dir = dir.path().join("bin20");
        let node24_dir = dir.path().join("bin24");
        let home_dir = dir.path().join("home");
        fs::create_dir(&script_dir).unwrap();
        fs::create_dir(&node20_dir).unwrap();
        fs::create_dir(&node24_dir).unwrap();
        fs::create_dir(&home_dir).unwrap();
        fs::set_permissions(&script_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&node20_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&node24_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&home_dir, fs::Permissions::from_mode(0o700)).unwrap();

        let script_node = script_dir.join("node");
        fs::write(&script_node, "#!/bin/sh\necho v22.22.1\n").unwrap();
        fs::set_permissions(&script_node, fs::Permissions::from_mode(0o755)).unwrap();

        compile_native_node_stub(
            &node20_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v20.20.2\");return 0;}\n",
        );
        let node24 = compile_native_node_stub(
            &node24_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v24.20.0\");return 0;}\n",
        );
        let canonical24 = fs::canonicalize(&node24).unwrap();

        std::env::remove_var("CHARIOX_NODE_BIN");
        std::env::set_var("HOME", &home_dir);
        std::env::set_var(
            "PATH",
            std::env::join_paths([&script_dir, &node20_dir, &node24_dir]).unwrap(),
        );
        assert_eq!(
            hook_node(),
            Some(canonical24),
            "Claude usage hook must skip wrapper script and Node 20 and select Node 24"
        );

        // Explicit CHARIOX_NODE_BIN pointing to a script is refused with no fallback to bare "node".
        std::env::set_var("CHARIOX_NODE_BIN", &script_node);
        assert_eq!(
            hook_node(),
            None,
            "explicit wrapper script CHARIOX_NODE_BIN must be refused with no PATH fallback"
        );
        let err = claude_hook_node_command()
            .expect_err("explicit wrapper script CHARIOX_NODE_BIN must not fall back to bare node")
            .to_string();
        assert!(
            err.contains("CHARIOX_NODE_BIN") && err.contains("wrapper script"),
            "expected clear CHARIOX_NODE_BIN refusal, got: {err}"
        );
    }
}
