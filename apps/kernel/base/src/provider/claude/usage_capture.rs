use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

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
    pub fn command(&self) -> String {
        let node = resolve_hook_node();
        self.command_in(
            self.usage_file.parent().unwrap_or_else(|| Path::new("")),
            &claude_hook_node_command_for(node.as_deref()),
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

pub fn claude_hook_node_command_for(node: Option<&Path>) -> String {
    node.map_or_else(|| "node".to_string(), shell_quote_path)
}

#[cfg(test)]
pub fn claude_hook_node_command() -> String {
    claude_hook_node_command_for(resolve_hook_node().as_deref())
}

thread_local! {
    static PRE_RESOLVED_HOOK_NODE: RefCell<Option<Option<PathBuf>>> =
        const { RefCell::new(None) };
}

static HOOK_NODE_WARMUP_RUNNING: AtomicBool = AtomicBool::new(false);

/// Runs `f` with a hook-node lookup already computed off-lock on a blocking thread so
/// synchronous `DaemonApp` / workflow launch paths reuse it without blocking Tokio workers.
pub fn with_pre_resolved_hook_node<R>(
    resolved: Option<Option<PathBuf>>,
    f: impl FnOnce() -> R,
) -> R {
    struct Guard(Option<Option<PathBuf>>);
    impl Drop for Guard {
        fn drop(&mut self) {
            PRE_RESOLVED_HOOK_NODE.with(|cell| {
                *cell.borrow_mut() = self.0.take();
            });
        }
    }
    let previous =
        PRE_RESOLVED_HOOK_NODE.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), resolved));
    let _guard = Guard(previous);
    f()
}

pub(in crate::provider) fn current_pre_resolved_hook_node() -> Option<Option<PathBuf>> {
    PRE_RESOLVED_HOOK_NODE.with(|cell| cell.borrow().clone())
}

/// Resolves the Node.js executable Claude's hooks run: prefers a trusted native Node.js (>= 22),
/// falls through a stale `CHARIOX_NODE_BIN` to `PATH`, then falls back to any trusted Node
/// executable (including Node 20 on macOS or trusted wrappers). Returns `None` when no trusted
/// Node is found so Claude hooks fall back to plain `node` rather than refusing Claude starts.
pub fn resolve_hook_node() -> Option<PathBuf> {
    chariox_app_runtime::worker_process::node::NodeRuntime::resolve_any_trusted_node_for_kernel()
}

/// Non-blocking (zero subprocess spawns) hook-node lookup for synchronous paths that run on a
/// Tokio worker thread without an explicit off-lock pre-resolution. Uses a cached Node >= 22 if
/// present, else returns the first trusted Node immediately and triggers a one-shot background
/// warm-up off the async worker pool so subsequent launches pick Node >= 22 from cache.
pub(in crate::provider) fn resolve_hook_node_nonblocking() -> Option<PathBuf> {
    let (path, cache_hit) =
        chariox_app_runtime::worker_process::node::NodeRuntime::resolve_cached_or_trusted_node_for_kernel()?;
    if !cache_hit
        && HOOK_NODE_WARMUP_RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn_blocking(|| {
                let _ = chariox_app_runtime::worker_process::node::NodeRuntime::resolve_any_trusted_node_for_kernel();
                HOOK_NODE_WARMUP_RUNNING.store(false, Ordering::Release);
            });
        } else {
            HOOK_NODE_WARMUP_RUNNING.store(false, Ordering::Release);
        }
    }
    Some(path)
}

/// The Node.js program Claude's hooks run; prefers Node >= 22, else any trusted Node.
pub fn hook_node() -> Option<PathBuf> {
    resolve_hook_node()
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
            Some(canonical24.clone()),
            "Claude usage hook must skip wrapper script and Node 20 and select Node 24"
        );

        // Stale CHARIOX_NODE_BIN (e.g. removed nvm path written by install-user.sh) falls through
        // to PATH so Claude starts are never refused.
        std::env::set_var("CHARIOX_NODE_BIN", dir.path().join("missing-node"));
        assert_eq!(
            hook_node(),
            Some(canonical24.clone()),
            "stale CHARIOX_NODE_BIN must fall through to good Node 24 on PATH"
        );
        assert_eq!(
            claude_hook_node_command(),
            shell_quote_path(&canonical24),
            "Claude hook command must use the PATH fallback Node"
        );
    }

    #[cfg(unix)]
    #[test]
    fn row3110_p1_claude_hook_accepts_node_20_and_wrapper_and_falls_back_to_plain_node() {
        use std::os::unix::fs::PermissionsExt;
        crate::test_support::isolated_env_test!();

        let dir = crate::test_support::TestTempDir::new("chariox-r3110-p1-claude-hook");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let script_dir = dir.path().join("bin-script");
        let node20_dir = dir.path().join("bin20");
        fs::create_dir(&script_dir).unwrap();
        fs::create_dir(&node20_dir).unwrap();
        fs::set_permissions(&script_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&node20_dir, fs::Permissions::from_mode(0o755)).unwrap();

        let script_node = script_dir.join("node");
        fs::write(&script_node, "#!/bin/sh\necho v20.20.2\n").unwrap();
        fs::set_permissions(&script_node, fs::Permissions::from_mode(0o755)).unwrap();
        let canonical_script = fs::canonicalize(&script_node).unwrap();

        let node20 = compile_native_node_stub(
            &node20_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v20.20.2\");return 0;}\n",
        );
        let canonical20 = fs::canonicalize(&node20).unwrap();

        // P1-1: Claude hooks must not refuse a machine with only Node 20 (e.g. macOS).
        std::env::set_var("CHARIOX_NODE_BIN", &node20);
        assert_eq!(
            resolve_hook_node(),
            Some(canonical20),
            "Claude hooks must accept trusted Node 20"
        );

        // P1-1: Claude hooks must not refuse an existing Linux install with a trusted wrapper.
        std::env::set_var("CHARIOX_NODE_BIN", &script_node);
        assert_eq!(
            resolve_hook_node(),
            Some(canonical_script),
            "Claude hooks must accept trusted Node wrapper script"
        );

        // When no trusted Node is available (resolved None), Claude hooks fall back to plain
        // `node` rather than refusing Claude starts.
        assert_eq!(claude_hook_node_command_for(None), "node");
        let request = crate::provider::LaunchProviderRequest::new(
            "session-r3110-plain-node",
            "claude",
            "claude",
            "default",
            "claude-sonnet-4-6",
        );
        let mut request = request;
        request.resolved_hook_node = Some(None);
        let files = super::super::native_tui::prepare_claude_native_tui_files(&request).expect(
            "prepare_claude_native_tui_files must fall back to plain node instead of failing",
        );
        let settings = fs::read_to_string(&files.settings_file).unwrap();
        assert!(
            settings.contains(" node "),
            "settings must fall back to plain `node` when no trusted Node is pre-resolved: {settings}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn row3110_p1_prepare_claude_native_tui_files_does_not_block_tokio_worker_on_hanging_node() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};
        crate::test_support::isolated_env_test!();

        let dir = crate::test_support::TestTempDir::new("chariox-r3110-p1-nonblock");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let hang_dir = dir.path().join("bin-hang");
        let node24_dir = dir.path().join("bin24");
        let home_dir = dir.path().join("home");
        fs::create_dir(&hang_dir).unwrap();
        fs::create_dir(&node24_dir).unwrap();
        fs::create_dir(&home_dir).unwrap();
        fs::set_permissions(&hang_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&node24_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&home_dir, fs::Permissions::from_mode(0o700)).unwrap();

        compile_native_node_stub(
            &hang_dir,
            "node",
            "#include <unistd.h>\nint main(void){sleep(30);return 0;}\n",
        );
        compile_native_node_stub(
            &node24_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v24.20.2\");return 0;}\n",
        );

        std::env::remove_var("CHARIOX_NODE_BIN");
        std::env::set_var("HOME", &home_dir);
        std::env::set_var(
            "PATH",
            std::env::join_paths([&hang_dir, &node24_dir]).unwrap(),
        );

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let request = crate::provider::LaunchProviderRequest::new(
                "session-r3110-p1",
                "claude",
                "claude",
                "default",
                "claude-sonnet-4-6",
            );
            let started = Instant::now();
            let _files = super::super::native_tui::prepare_claude_native_tui_files(&request)
                .expect("prepare_claude_native_tui_files must succeed without blocking Tokio");
            let elapsed = started.elapsed();
            assert!(
                elapsed < Duration::from_millis(500),
                "prepare_claude_native_tui_files blocked Tokio async worker for {elapsed:?}"
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn row3110_p2_claude_hook_falls_back_to_path_when_chariox_node_bin_missing() {
        use std::os::unix::fs::PermissionsExt;
        crate::test_support::isolated_env_test!();

        let dir = crate::test_support::TestTempDir::new("chariox-r3110-p2-missing-env");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let node24_dir = dir.path().join("bin24");
        let home_dir = dir.path().join("home");
        fs::create_dir(&node24_dir).unwrap();
        fs::create_dir(&home_dir).unwrap();
        fs::set_permissions(&node24_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&home_dir, fs::Permissions::from_mode(0o700)).unwrap();

        let node24 = compile_native_node_stub(
            &node24_dir,
            "node",
            "#include <stdio.h>\nint main(void){puts(\"v24.20.2\");return 0;}\n",
        );
        let canonical24 = fs::canonicalize(&node24).unwrap();

        // Stale CHARIOX_NODE_BIN (e.g. removed nvm version) must NOT break Claude starts when
        // a good Node exists on PATH.
        std::env::set_var("HOME", &home_dir);
        std::env::set_var("CHARIOX_NODE_BIN", dir.path().join("deleted-nvm-node"));
        std::env::set_var("PATH", std::env::join_paths([&node24_dir]).unwrap());
        assert_eq!(
            hook_node(),
            Some(canonical24),
            "Claude hooks must fall through from deleted CHARIOX_NODE_BIN to good Node on PATH"
        );
    }
}
