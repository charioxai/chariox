//! Build inputs are source files, never a caller-selected shell command.
use crate::runtime::bounded_process::BoundedChildExt as _;
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use chariox_app_package::{developer, Limits};
use sha2::{Digest, Sha256};

pub struct Build {
    pub app_id: String,
    pub bytes: Vec<u8>,
    pub digest: String,
}

pub(super) fn build(
    directory: &Path,
    scratch_parent: &Path,
    stopped: &AtomicBool,
) -> Result<Build, super::Failure> {
    let root = fs::canonicalize(directory).map_err(|_| super::Failure { code: crate::local::AppDevPushFailureCode::SourceUnavailable, message: "App source directory is unavailable on this kernel. Restore this workspace path or use files put to place source there. A remote TUI can use /app dev on its client-side folder through package upload.".to_owned() })?;
    let limits = Limits::default();
    let manifest_path = root.join("app.json");
    let metadata = fs::symlink_metadata(&manifest_path)
        .map_err(|_| "App source needs app.json.".to_owned())?;
    if !metadata.is_file() || metadata.len() > limits.max_metadata_bytes as u64 {
        return Err("app.json must be a regular file within the package metadata limit.".into());
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).map_err(|_| "Could not read app.json.")?)
            .map_err(|_| "app.json is invalid JSON.")?;
    let app_id = manifest["appId"]
        .as_str()
        .ok_or("app.json needs appId.")?
        .to_owned();
    let mut files =
        developer::read_bundle(&root.join("bundle"), &limits).map_err(|error| error.message)?;
    if manifest["schema"] == "chariox.app.v2" {
        match manifest["runtime"]["engine"].as_str() {
            Some("node") => {
                let name = manifest["runtime"]["entry"]
                    .as_str()
                    .ok_or("app.json needs runtime.entry.")?;
                if Path::new(name)
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_)))
                    || !name.starts_with("runtime/")
                    || !(name.ends_with(".mjs") || name.ends_with(".js"))
                {
                    return Err(
                        "runtime.entry must be a relative path inside runtime/ ending in .mjs or .js."
                            .into(),
                    );
                }
                if !files.contains_key(name) {
                    let scratch = Scratch::new(scratch_parent)?;
                    let output = scratch.0.join("index.mjs");
                    let tools = std::env::var_os("CHARIOX_APP_SDK_TOOLS")
                        .map(PathBuf::from)
                        .ok_or(
                            "Set CHARIOX_APP_SDK_TOOLS to the installed pinned App SDK tools directory, or pre-bundle runtime.entry in bundle/, then retry.",
                        )?;
                    let entry_src = match manifest["build"]["language"].as_str() {
                        Some("typescript") => "app.ts",
                        Some("javascript") => "app.js",
                        _ => {
                            return Err(
                                "Node App source must either include runtime.entry under bundle/ or set build.language to typescript or javascript."
                                    .into(),
                            )
                        }
                    };
                    let deadline = Instant::now() + BUILD_TIMEOUT;
                    let node_bin = resolve_node_for_build(&scratch.0, stopped, deadline)?;
                    let mut command = Command::new(&node_bin);
                    command
                        .arg(tools.join("build-node.mjs"))
                        .arg(root.join(entry_src))
                        .arg(&output)
                        .current_dir(&root)
                        .env("TMPDIR", &scratch.0)
                        .stdin(Stdio::null());
                    run_with_deadline(&mut command, &scratch.0, stopped, deadline)?;
                    let mut built =
                        File::open(output).map_err(|_| "Build did not produce a Node bundle.")?;
                    let mut bytes = Vec::new();
                    built
                        .by_ref()
                        .take(limits.max_file_bytes as u64 + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|_| "Could not read built Node bundle.")?;
                    if bytes.len() > limits.max_file_bytes {
                        return Err("Built Node bundle exceeds the package file limit.".into());
                    }
                    files.insert(name.to_owned(), bytes);
                    let notices_dir = scratch.0.join("index.mjs.notices");
                    if notices_dir.is_dir() {
                        let notice_files = developer::read_bundle(&notices_dir, &limits)
                            .map_err(|error| error.message)?;
                        for (rel, notice_bytes) in notice_files {
                            files.insert(format!("{name}.notices/{rel}"), notice_bytes);
                        }
                    }
                }
            }
            Some("wasm") | None => {
                match manifest["build"]["language"].as_str() {
                    Some("rust") => {}
                    Some("typescript" | "javascript") => {
                        return Err(
                            "TypeScript and JavaScript Apps target runtime.engine \"node\"; QuickJS-in-WASM has been retired."
                                .into(),
                        )
                    }
                    _ => {
                        return Err(
                            "Unsupported App build language; use the pinned Rust WASM SDK or runtime.engine \"node\"."
                                .into(),
                        )
                    }
                }
                let scratch = Scratch::new(scratch_parent)?;
                let output = scratch.0.join("app.wasm");
                let tools = std::env::var_os("CHARIOX_APP_SDK_TOOLS")
                    .map(PathBuf::from)
                    .ok_or(
                        "Set CHARIOX_APP_SDK_TOOLS to the installed pinned App SDK tools directory, then retry.",
                    )?;
                let mut command = if let Some(runner) = std::env::var_os("CHARIOX_APP_CARGO_RUNNER")
                {
                    let mut command = Command::new(runner);
                    command.arg("python3");
                    command
                } else {
                    Command::new("python3")
                };
                command
                    .arg(tools.join("build-rust.py"))
                    .arg(root.join("Cargo.toml"))
                    .arg(&output)
                    .current_dir(&root)
                    .env("TMPDIR", &scratch.0)
                    .stdin(Stdio::null());
                run(&mut command, &scratch.0, stopped)?;
                let name = manifest["runtime"]["component"]
                    .as_str()
                    .ok_or("app.json needs runtime.component.")?;
                if Path::new(name)
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_)))
                    || name.is_empty()
                {
                    return Err("runtime.component must be a relative package path.".into());
                }
                let mut component =
                    File::open(output).map_err(|_| "Build did not produce a component.")?;
                let mut bytes = Vec::new();
                component
                    .by_ref()
                    .take(limits.max_file_bytes as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| "Could not read built component.")?;
                if bytes.len() > limits.max_file_bytes {
                    return Err("Built component exceeds the package file limit.".into());
                }
                files.insert(name.to_owned(), bytes);
            }
            Some(_) => {
                return Err("Unsupported runtime.engine; expected \"node\" or \"wasm\".".into())
            }
        }
    }
    pack(manifest, files, app_id, &limits).map_err(Into::into)
}

fn pack(
    manifest: serde_json::Value,
    files: BTreeMap<String, Vec<u8>>,
    app_id: String,
    limits: &Limits,
) -> Result<Build, String> {
    let (_, bytes) =
        developer::pack_dev_files(manifest, &files, limits).map_err(|error| error.message)?;
    let digest = format!("sha256:{:x}", Sha256::digest(&bytes));
    Ok(Build {
        app_id,
        bytes,
        digest,
    })
}

struct Scratch(PathBuf);
impl Scratch {
    fn new(parent: &Path) -> Result<Self, String> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|_| "Could not create kernel App build storage.")?;
        let path = parent.join(format!("build-{:016x}", rand::random::<u64>()));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|_| "Could not create private App build directory.")?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const BUILD_TIMEOUT: Duration = Duration::from_secs(300);
const NODE_PROBE_TIMEOUT: Duration = Duration::from_secs(120);
const NODE_UNAVAILABLE_ERR: &str = "Could not locate a trusted Node.js >= 22 executable to build this Node App; install Node.js 22 or newer with this machine's package manager, then retry.";
const NODE_CONFIGURED_UNUSABLE_ERR: &str = "Configured CHARIOX_NODE_BIN is missing, untrusted, or not a native executable (wrapper scripts are not accepted) to build this Node App; point CHARIOX_NODE_BIN to a real Node.js 22 or newer binary or unset it, then retry.";

enum ProbeOutcome {
    Version(String),
    Failed,
    CandidateTimedOut,
}

fn resolve_node_for_build(
    scratch: &Path,
    stopped: &AtomicBool,
    deadline: Instant,
) -> Result<PathBuf, String> {
    if stopped.load(Ordering::Acquire) {
        return Err(
            "App build cancelled because the kernel is shutting down; retry after restart.".into(),
        );
    }
    let has_explicit_node = std::env::var_os("CHARIOX_NODE_BIN")
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    let source =
        chariox_app_runtime::worker_process::node::NodeRuntime::trusted_node_candidates_for_kernel(
        )
        .map_err(|_| {
            if has_explicit_node {
                NODE_CONFIGURED_UNUSABLE_ERR.to_owned()
            } else {
                NODE_UNAVAILABLE_ERR.to_owned()
            }
        })?;
    resolve_node_from_source(source, scratch, stopped, deadline, NODE_PROBE_TIMEOUT)
}

fn resolve_node_from_source(
    source: chariox_app_runtime::worker_process::node::NodeCandidateSource,
    scratch: &Path,
    stopped: &AtomicBool,
    build_deadline: Instant,
    per_candidate_timeout: Duration,
) -> Result<PathBuf, String> {
    use chariox_app_runtime::worker_process::node::{NodeCandidateSource, NodeRuntime};

    match source {
        NodeCandidateSource::Explicit(candidate) => match probe_node_version(
            &candidate,
            scratch,
            stopped,
            build_deadline,
            per_candidate_timeout,
        )? {
            ProbeOutcome::Version(version) if NodeRuntime::is_supported_node_version(&version) => {
                Ok(candidate)
            }
            ProbeOutcome::CandidateTimedOut => Err(
                "Configured CHARIOX_NODE_BIN timed out while probing Node.js version; verify CHARIOX_NODE_BIN and retry."
                    .into(),
            ),
            ProbeOutcome::Version(_) | ProbeOutcome::Failed => Err(NODE_UNAVAILABLE_ERR.to_owned()),
        },
        NodeCandidateSource::Discovered(candidates) => {
            let mut saw_timeout = false;
            for candidate in candidates {
                match probe_node_version(
                    &candidate,
                    scratch,
                    stopped,
                    build_deadline,
                    per_candidate_timeout,
                )? {
                    ProbeOutcome::Version(version)
                        if NodeRuntime::is_supported_node_version(&version) =>
                    {
                        return Ok(candidate);
                    }
                    // Automatic candidate stalled: BuildChild already killed and reaped its
                    // process group; continue probing subsequent candidates within budget.
                    ProbeOutcome::CandidateTimedOut => {
                        saw_timeout = true;
                        continue;
                    }
                    ProbeOutcome::Version(_) | ProbeOutcome::Failed => continue,
                }
            }
            if saw_timeout {
                Err("Timed out while probing Node.js version; retry the build.".into())
            } else {
                Err(NODE_UNAVAILABLE_ERR.to_owned())
            }
        }
    }
}

fn probe_node_version(
    candidate: &Path,
    scratch: &Path,
    stopped: &AtomicBool,
    build_deadline: Instant,
    per_candidate_timeout: Duration,
) -> Result<ProbeOutcome, String> {
    let out_path = scratch.join("node-version.out");
    let out_file =
        File::create(&out_path).map_err(|_| "Could not create Node probe diagnostics.")?;
    let mut command = Command::new(candidate);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(out_file)
        .stderr(Stdio::null())
        .process_group(0);
    let Ok(child) = command.spawn() else {
        return Ok(ProbeOutcome::Failed);
    };
    let mut child = BuildChild {
        child,
        wait_authority: true,
    };
    let candidate_deadline = (Instant::now() + per_candidate_timeout).min(build_deadline);
    loop {
        if stopped.load(Ordering::Acquire) {
            return Err(
                "App build cancelled because the kernel is shutting down; retry after restart."
                    .into(),
            );
        }
        let now = Instant::now();
        if now >= build_deadline {
            return Err(
                "App build exceeded five minutes; inspect the source and pinned toolchain, then retry."
                    .into(),
            );
        }
        if now >= candidate_deadline {
            return Ok(ProbeOutcome::CandidateTimedOut);
        }
        if fs::metadata(&out_path).is_ok_and(|metadata| metadata.len() > 1024) {
            return Ok(ProbeOutcome::Failed);
        }
        if let Some(success) = child
            .exited()
            .map_err(|_| "Could not collect Node probe status.")?
        {
            if !success {
                return Ok(ProbeOutcome::Failed);
            }
            let Ok(file) = File::open(&out_path) else {
                return Ok(ProbeOutcome::Failed);
            };
            let mut bytes = Vec::new();
            if file.take(1024).read_to_end(&mut bytes).is_err() {
                return Ok(ProbeOutcome::Failed);
            }
            return Ok(match String::from_utf8(bytes) {
                Ok(version) => ProbeOutcome::Version(version),
                Err(_) => ProbeOutcome::Failed,
            });
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn run(command: &mut Command, scratch: &Path, stopped: &AtomicBool) -> Result<(), String> {
    run_with_deadline(command, scratch, stopped, Instant::now() + BUILD_TIMEOUT)
}

fn run_with_deadline(
    command: &mut Command,
    scratch: &Path,
    stopped: &AtomicBool,
    deadline: Instant,
) -> Result<(), String> {
    let log_path = scratch.join("build.log");
    let log = File::create(&log_path).map_err(|_| "Could not create build diagnostics.")?;
    command
        .stdout(
            log.try_clone()
                .map_err(|_| "Could not capture build diagnostics.")?,
        )
        .stderr(log)
        .process_group(0);
    let mut child = BuildChild { child: command.spawn().map_err(|_| "Could not start the App compiler. Install the pinned SDK toolchain and its Node/Python prerequisites.")?, wait_authority: true };
    loop {
        if stopped.load(Ordering::Acquire) {
            return Err(
                "App build cancelled because the kernel is shutting down; retry after restart."
                    .into(),
            );
        }
        if Instant::now() >= deadline {
            return Err("App build exceeded five minutes; inspect the source and pinned toolchain, then retry.".into());
        }
        if fs::metadata(&log_path).is_ok_and(|metadata| metadata.len() > 1024 * 1024) {
            return Err(
                "App build exceeded its diagnostic output limit; reduce compiler output and retry."
                    .into(),
            );
        }
        if let Some(success) = child
            .exited()
            .map_err(|_| "Could not collect App compiler status.")?
        {
            if success {
                return Ok(());
            }
            let mut log = File::open(&log_path)
                .map_err(|_| "App compiler failed; diagnostics are unavailable.")?;
            let _ = log.seek(SeekFrom::End(-4096));
            let mut bytes = Vec::new();
            log.take(4096)
                .read_to_end(&mut bytes)
                .map_err(|_| "Could not read build diagnostics.")?;
            return Err(format!(
                "App build failed. Fix the source or pinned toolchain and save again.\n{}",
                String::from_utf8_lossy(&bytes)
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct BuildChild {
    child: Child,
    wait_authority: bool,
}
impl BuildChild {
    fn exited(&mut self) -> std::io::Result<Option<bool>> {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id() as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ECHILD) {
                self.wait_authority = false;
            }
            if error.kind() == std::io::ErrorKind::Interrupted {
                return Ok(None);
            }
            return Err(error);
        }
        let info = unsafe { info.assume_init() };
        if unsafe { info.si_pid() } == 0 {
            return Ok(None);
        }
        Ok(Some(
            info.si_code == libc::CLD_EXITED && unsafe { info.si_status() } == 0,
        ))
    }
}
impl Drop for BuildChild {
    fn drop(&mut self) {
        // process_group(0) created this group solely for our compiler and its
        // descendants. Keep the leader unreaped until after group cleanup.
        if !self.wait_authority {
            return;
        }
        if let Ok(pid) = i32::try_from(self.child.id()) {
            if pid > 1 {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
            }
        }
        let _ = self.child.bounded_wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dev_push_build_accepts_prebundled_node_v2_bundle_and_refuses_quickjs_wasm() {
        let dir = crate::test_support::TestWorktree::new("app-dev-push-node-v2");
        let scratch = dir.path().join("scratch");
        let source = dir.path().join("source");
        fs::create_dir_all(source.join("bundle/runtime")).unwrap();
        fs::create_dir_all(source.join("bundle/ui")).unwrap();
        fs::create_dir_all(source.join("bundle/schemas")).unwrap();
        fs::write(
            source.join("bundle/runtime/index.mjs"),
            b"export const handlers = { register() {} };\n",
        )
        .unwrap();
        fs::write(source.join("bundle/ui/index.html"), b"<!doctype html>").unwrap();
        fs::write(source.join("bundle/schemas/tools.json"), br#"{"tools":[]}"#).unwrap();
        let node_manifest = json!({
            "schema": "chariox.app.v2",
            "appId": "com.example.dev.node",
            "version": "1.0.0",
            "publisher": { "id": "local_dev", "keyId": "kernel-dev", "name": "Local Dev" },
            "appContractVersion": 3,
            "resourcePolicy": "chariox.app.resources.v1",
            "brokerContract": "1.1.0",
            "requiredFeatures": ["node-v8"],
            "runtime": { "engine": "node", "entry": "runtime/index.mjs" },
            "build": { "language": "javascript", "toolchain": "node-lts@24", "sdkVersion": "0.1.0" },
            "ui": { "entry": "ui/index.html" },
            "tools": "schemas/tools.json",
            "capabilities": {}
        });
        fs::write(
            source.join("app.json"),
            serde_json::to_vec(&node_manifest).unwrap(),
        )
        .unwrap();
        let stopped = AtomicBool::new(false);
        let built = match build(&source, &scratch, &stopped) {
            Ok(built) => built,
            Err(err) => panic!("node v2 dev build should succeed: {}", err.message),
        };
        assert_eq!(built.app_id, "com.example.dev.node");
        assert!(built.digest.starts_with("sha256:"));
        assert!(!built.bytes.is_empty());

        // TypeScript targeting runtime.engine "wasm" (retired QuickJS-in-WASM) is rejected.
        let retired_manifest = json!({
            "schema": "chariox.app.v2",
            "appId": "com.example.dev.retired",
            "version": "1.0.0",
            "publisher": { "id": "local_dev", "keyId": "kernel-dev", "name": "Local Dev" },
            "appContractVersion": 3,
            "resourcePolicy": "chariox.app.resources.v1",
            "world": "chariox:app/app@1.0.0",
            "requiredFeatures": ["wasm-component"],
            "runtime": { "engine": "wasm", "component": "runtime/app.wasm" },
            "build": { "language": "typescript" },
            "ui": { "entry": "ui/index.html" },
            "tools": "schemas/tools.json",
            "capabilities": {}
        });
        fs::write(
            source.join("app.json"),
            serde_json::to_vec(&retired_manifest).unwrap(),
        )
        .unwrap();
        let err = build(&source, &scratch, &stopped)
            .err()
            .expect("retired QuickJS wasm build must fail");
        assert!(
            err.message.contains("QuickJS-in-WASM"),
            "unexpected error: {}",
            err.message
        );
    }

    #[test]
    fn dev_push_build_uses_verified_chariox_node_bin_outside_stripped_path() {
        use std::os::unix::fs::PermissionsExt;

        let _env_guard = crate::env_lock::lock();
        let dir = crate::test_support::TestWorktree::new("app-dev-push-node-bin");
        let scratch = dir.path().join("scratch");
        let source = dir.path().join("source");
        let tools = dir.path().join("tools");
        let empty_path = dir.path().join("empty-path");
        let private_node_dir = dir.path().join("custom-node");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir_all(source.join("bundle/ui")).unwrap();
        fs::create_dir_all(source.join("bundle/schemas")).unwrap();
        fs::create_dir_all(&tools).unwrap();
        fs::create_dir_all(&empty_path).unwrap();
        fs::create_dir_all(&private_node_dir).unwrap();
        fs::set_permissions(&private_node_dir, fs::Permissions::from_mode(0o700)).unwrap();

        fs::write(source.join("bundle/ui/index.html"), b"<!doctype html>").unwrap();
        fs::write(source.join("bundle/schemas/tools.json"), br#"{"tools":[]}"#).unwrap();
        fs::write(
            source.join("app.ts"),
            b"export const handlers = { register() {} };\n",
        )
        .unwrap();
        let manifest = json!({
            "schema": "chariox.app.v2",
            "appId": "com.example.dev.node.custom",
            "version": "1.0.0",
            "publisher": { "id": "local_dev", "keyId": "kernel-dev", "name": "Local Dev" },
            "appContractVersion": 3,
            "resourcePolicy": "chariox.app.resources.v1",
            "brokerContract": "1.1.0",
            "requiredFeatures": ["node-v8"],
            "runtime": { "engine": "node", "entry": "runtime/index.mjs" },
            "build": { "language": "typescript", "toolchain": "node-lts@24", "sdkVersion": "0.1.0" },
            "ui": { "entry": "ui/index.html" },
            "tools": "schemas/tools.json",
            "capabilities": {}
        });
        fs::write(
            source.join("app.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        // Trusted Node >= v22 native executable outside PATH (mimics installer-configured CHARIOX_NODE_BIN).
        let custom_node = private_node_dir.join("node-custom");
        let custom_src = private_node_dir.join("node-custom.c");
        let marker = dir.path().join("custom-node-ran");
        let marker_c = marker
            .to_str()
            .unwrap()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let c_source = format!(
            "#include <stdio.h>\n#include <string.h>\nint main(int argc, char **argv){{if(argc>1&&strcmp(argv[1],\"--version\")==0){{puts(\"v24.11.0\");return 0;}}FILE *m=fopen(\"{marker_c}\",\"w\");if(m){{fputs(argv[0],m);fclose(m);}}if(argc>3){{FILE *o=fopen(argv[3],\"w\");if(o){{fputs(\"export const handlers = {{ register() {{}} }};\\n\",o);fclose(o);}}}}return 0;}}\n"
        );
        fs::write(&custom_src, c_source).unwrap();
        let cc_status =
            Command::new(std::env::var_os("CC").unwrap_or_else(|| std::ffi::OsString::from("cc")))
                .args(["-O0", "-o"])
                .arg(&custom_node)
                .arg(&custom_src)
                .status()
                .expect("cc must be available to compile custom node test stub");
        let _ = fs::remove_file(&custom_src);
        assert!(cc_status.success(), "cc failed compiling custom_node");
        fs::set_permissions(&custom_node, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(
            tools.join("build-node.mjs"),
            b"// invoked via custom_node\n",
        )
        .unwrap();

        // Strip PATH so bare `node` is absent; CHARIOX_NODE_BIN must be used.
        std::env::set_var("PATH", &empty_path);
        std::env::set_var("CHARIOX_APP_SDK_TOOLS", &tools);
        std::env::set_var("CHARIOX_NODE_BIN", &custom_node);

        let stopped = AtomicBool::new(false);
        let built = match build(&source, &scratch, &stopped) {
            Ok(built) => built,
            Err(err) => panic!(
                "dev push with CHARIOX_NODE_BIN outside PATH failed: {}",
                err.message
            ),
        };
        assert_eq!(built.app_id, "com.example.dev.node.custom");
        assert!(built.digest.starts_with("sha256:"));
        assert!(
            marker.exists(),
            "dev push must invoke the configured CHARIOX_NODE_BIN"
        );

        // Untrusted world-writable CHARIOX_NODE_BIN must be rejected BEFORE execution.
        let trap_marker = dir.path().join("trap-ran");
        let trap_node = private_node_dir.join("trap-node");
        fs::write(
            &trap_node,
            format!(
                "#!/bin/sh\ntouch '{}'\necho v24.11.0\n",
                trap_marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&trap_node, fs::Permissions::from_mode(0o777)).unwrap();
        std::env::set_var("CHARIOX_NODE_BIN", &trap_node);
        let err = build(&source, &scratch, &stopped)
            .err()
            .expect("world-writable CHARIOX_NODE_BIN must fail closed");
        assert!(
            err.message.contains("CHARIOX_NODE_BIN")
                && err.message.contains("wrapper scripts are not accepted"),
            "unexpected error: {}",
            err.message
        );
        assert!(
            !trap_marker.exists(),
            "untrusted CHARIOX_NODE_BIN must never execute"
        );

        // Trusted-permissions wrapper script CHARIOX_NODE_BIN must also be refused clearly.
        let script_marker = dir.path().join("script-ran");
        let script_node = private_node_dir.join("script-node");
        fs::write(
            &script_node,
            format!(
                "#!/bin/sh\ntouch '{}'\necho v24.11.0\n",
                script_marker.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&script_node, fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("CHARIOX_NODE_BIN", &script_node);
        let script_err = build(&source, &scratch, &stopped)
            .err()
            .expect("wrapper script CHARIOX_NODE_BIN must fail closed");
        assert!(
            script_err.message.contains("CHARIOX_NODE_BIN")
                && script_err
                    .message
                    .contains("wrapper scripts are not accepted"),
            "unexpected wrapper-script error: {}",
            script_err.message
        );
        assert!(
            !script_marker.exists(),
            "wrapper script CHARIOX_NODE_BIN must never execute"
        );
    }

    #[test]
    fn dev_push_node_probe_honors_cancellation_flag() {
        use std::{os::unix::fs::PermissionsExt, sync::Arc};

        let _env_guard = crate::env_lock::lock();
        let dir = crate::test_support::TestWorktree::new("app-dev-push-node-probe-cancel");
        let scratch = dir.path().join("scratch");
        let source = dir.path().join("source");
        let tools = dir.path().join("tools");
        let private_node_dir = dir.path().join("stalled-node");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir_all(source.join("bundle/ui")).unwrap();
        fs::create_dir_all(source.join("bundle/schemas")).unwrap();
        fs::create_dir_all(&tools).unwrap();
        fs::create_dir_all(&private_node_dir).unwrap();
        fs::set_permissions(&private_node_dir, fs::Permissions::from_mode(0o700)).unwrap();

        fs::write(source.join("bundle/ui/index.html"), b"<!doctype html>").unwrap();
        fs::write(source.join("bundle/schemas/tools.json"), br#"{"tools":[]}"#).unwrap();
        fs::write(
            source.join("app.ts"),
            b"export const handlers = { register() {} };\n",
        )
        .unwrap();
        let manifest = json!({
            "schema": "chariox.app.v2",
            "appId": "com.example.dev.node.cancel",
            "version": "1.0.0",
            "publisher": { "id": "local_dev", "keyId": "kernel-dev", "name": "Local Dev" },
            "appContractVersion": 3,
            "resourcePolicy": "chariox.app.resources.v1",
            "brokerContract": "1.1.0",
            "requiredFeatures": ["node-v8"],
            "runtime": { "engine": "node", "entry": "runtime/index.mjs" },
            "build": { "language": "typescript", "toolchain": "node-lts@24", "sdkVersion": "0.1.0" },
            "ui": { "entry": "ui/index.html" },
            "tools": "schemas/tools.json",
            "capabilities": {}
        });
        fs::write(
            source.join("app.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        // Trusted native Node candidate that hangs on --version unless killed by cancellation.
        let stalled_node = private_node_dir.join("node-stalled");
        let stalled_src = private_node_dir.join("node-stalled.c");
        fs::write(
            &stalled_src,
            "#include <unistd.h>\nint main(void){sleep(60);return 0;}\n",
        )
        .unwrap();
        let cc_status =
            Command::new(std::env::var_os("CC").unwrap_or_else(|| std::ffi::OsString::from("cc")))
                .args(["-O0", "-o"])
                .arg(&stalled_node)
                .arg(&stalled_src)
                .status()
                .expect("cc must be available to compile stalled node test stub");
        let _ = fs::remove_file(&stalled_src);
        assert!(cc_status.success(), "cc failed compiling stalled_node");
        fs::set_permissions(&stalled_node, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(tools.join("build-node.mjs"), b"// never reached\n").unwrap();

        std::env::set_var("CHARIOX_APP_SDK_TOOLS", &tools);
        std::env::set_var("CHARIOX_NODE_BIN", &stalled_node);

        let stopped = Arc::new(AtomicBool::new(false));
        let stop_trigger = stopped.clone();
        let cancel_thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            stop_trigger.store(true, Ordering::Release);
        });

        let started = Instant::now();
        let err = build(&source, &scratch, &stopped)
            .err()
            .expect("stalled Node probe must fail on cancellation");
        let elapsed = started.elapsed();
        cancel_thread.join().unwrap();

        assert!(
            err.message.contains("cancelled"),
            "unexpected error: {}",
            err.message
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "stalled Node probe must cancel promptly instead of waiting 120s (took {elapsed:?})"
        );
    }

    #[test]
    fn dev_push_node_probe_falls_back_past_stalled_automatic_candidate_and_fails_stalled_override()
    {
        use chariox_app_runtime::worker_process::node::NodeCandidateSource;
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::test_support::TestWorktree::new("app-dev-push-node-probe-fallback");
        let scratch = dir.path().join("scratch");
        let bin_dir = dir.path().join("bins");
        fs::create_dir_all(&scratch).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(&bin_dir, fs::Permissions::from_mode(0o700)).unwrap();

        let stalled = bin_dir.join("node-stalled");
        fs::write(&stalled, "#!/bin/sh\nexec sleep 60\n").unwrap();
        fs::set_permissions(&stalled, fs::Permissions::from_mode(0o755)).unwrap();

        let working = bin_dir.join("node-working");
        fs::write(&working, "#!/bin/sh\necho v24.11.0\n").unwrap();
        fs::set_permissions(&working, fs::Permissions::from_mode(0o755)).unwrap();

        let stopped = AtomicBool::new(false);

        // Automatic discovery: stalled first candidate times out at per-candidate bound,
        // is killed cleanly, and falls back to the second working candidate promptly.
        let started = Instant::now();
        let resolved = resolve_node_from_source(
            NodeCandidateSource::Discovered(vec![stalled.clone(), working.clone()]),
            &scratch,
            &stopped,
            Instant::now() + Duration::from_secs(30),
            Duration::from_millis(200),
        )
        .expect("automatic discovery must fall back past stalled first candidate");
        assert_eq!(resolved, working);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "automatic fallback must finish promptly (took {:?})",
            started.elapsed()
        );

        // Explicit override: stalled CHARIOX_NODE_BIN must fail strictly on per-candidate timeout.
        let started_explicit = Instant::now();
        let err = resolve_node_from_source(
            NodeCandidateSource::Explicit(stalled),
            &scratch,
            &stopped,
            Instant::now() + Duration::from_secs(30),
            Duration::from_millis(200),
        )
        .expect_err("stalled explicit CHARIOX_NODE_BIN must fail strictly");
        assert!(
            err.contains("CHARIOX_NODE_BIN") && err.contains("timed out"),
            "unexpected error: {err}"
        );
        assert!(
            started_explicit.elapsed() < Duration::from_secs(5),
            "explicit override timeout must return promptly (took {:?})",
            started_explicit.elapsed()
        );
    }
}
