// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-10/MP-11: loopback gateways have the kernel's lifetime, never a relay tunnel.
use super::agent_trigger_http::http_error;
use super::*;
use crate::session::AgentTrigger;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

const AGENT_TRIGGER_GATEWAY_ENTRY_ENV: &str = "CHARIOX_AGENT_TRIGGER_GATEWAY_ENTRY";
const AGENT_TRIGGER_GATEWAY_RELATIVE: &str =
    "share/chariox/agent-trigger-gateway/agent-trigger-main.mjs";
const SYSTEM_AGENT_TRIGGER_GATEWAY_ENTRY: &str =
    "/usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs";
const NODE_VERSION_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Default)]
pub struct AgentTriggerGatewayStore(Arc<tokio::sync::Mutex<GatewayState>>);
#[derive(Default)]
struct GatewayState {
    children: BTreeMap<String, Child>,
    /// The Room and the key of each address, as it is masked in that Room's history.
    masked: BTreeMap<String, (String, String)>,
    retry_at: BTreeMap<String, u64>,
}

impl KernelRuntimeState {
    pub async fn start_agent_trigger_gateway(
        &self,
        session_id: &str,
        trigger: &AgentTrigger,
    ) -> Result<(), DaemonError> {
        let crate::session::AgentTriggerSource::Http { port, .. } = trigger.source() else {
            return Ok(());
        };
        let key = format!("{session_id}:{}", trigger.id());
        let mut gateways = self.owned.agent_trigger_gateways.0.lock().await;
        if let Some(child) = gateways.children.get_mut(&key) {
            if child
                .try_wait()
                .map_err(|e| http_error(e.to_string()))?
                .is_none()
            {
                return Ok(());
            }
        }
        gateways.children.remove(&key);
        self.mask_agent_address(&mut gateways, &key, session_id, trigger.id())?;
        let result = launch_gateway(self, session_id, trigger.id(), port.get()).await;
        match result {
            Ok(child) => {
                gateways.children.insert(key.clone(), child);
                gateways.retry_at.remove(&key);
                Ok(())
            }
            Err(error) => {
                gateways
                    .retry_at
                    .insert(key, crate::session::unix_epoch_ms().saturating_add(5000));
                Err(error)
            }
        }
    }

    /// Whoever has the address may use it, so its key is written into no history, notice or
    /// answer to an agent. A key that is gone is forgotten: a Room keeps only so many.
    fn mask_agent_address(
        &self,
        gateways: &mut GatewayState,
        gateway: &str,
        room: &str,
        trigger: &str,
    ) -> Result<(), DaemonError> {
        // As it is now: the caller's copy of the trigger can be older than a new key.
        let Some(key) = self
            .owned
            .session_store
            .read()
            .non_ended_session_refs()
            .find(|session| session.id() == room)
            .and_then(|session| session.agent_triggers().iter().find(|t| t.id() == trigger))
            .and_then(|trigger| trigger.address_key().map(str::to_owned))
        else {
            return Err(http_error("the HTTP trigger no longer exists"));
        };
        if gateways
            .masked
            .get(gateway)
            .is_some_and(|(_, known)| *known == key)
        {
            return Ok(());
        }
        {
            let _history = self.owned.operational_history_store.lock_public_history()?;
            self.owned
                .room_secret_observations
                .register_stored_with_locked_public_history(room, &key)?;
        }
        if let Some((room, old)) = gateways
            .masked
            .insert(gateway.to_owned(), (room.to_owned(), key))
        {
            self.unmask_agent_address(&room, &old);
        }
        Ok(())
    }

    fn unmask_agent_address(&self, room: &str, key: &str) {
        let _ = self
            .owned
            .room_secret_observations
            .drop_value(room, "", key, false);
    }

    /// Ends the gateway that knows the old key and starts one that reads the new key.
    pub async fn restart_agent_trigger_gateway(
        &self,
        session_id: &str,
        trigger: &AgentTrigger,
    ) -> Result<(), DaemonError> {
        let key = format!("{session_id}:{}", trigger.id());
        let old = self
            .owned
            .agent_trigger_gateways
            .0
            .lock()
            .await
            .children
            .remove(&key);
        if let Some(mut child) = old {
            // It holds the port until it has ended.
            child
                .kill()
                .await
                .map_err(|e| http_error(format!("cannot end the old gateway: {e}")))?;
        }
        self.start_agent_trigger_gateway(session_id, trigger).await
    }

    /// Row 2000: an address made by an earlier kernel gets a key before its gateway starts.
    pub fn key_guessable_agent_addresses(&self) {
        let rooms: Vec<String> = self
            .owned
            .session_store
            .read()
            .non_ended_session_refs()
            .filter(|session| {
                session
                    .agent_triggers()
                    .iter()
                    .any(crate::session::AgentTrigger::address_is_guessable)
            })
            .map(|session| session.id().to_owned())
            .collect();
        for room in rooms {
            let changed = self
                .owned
                .session_store
                .write()
                .key_guessable_agent_addresses(&room);
            if changed.is_ok() {
                let _ = self
                    .owned
                    .persist_agent_trigger_session(&room, "agent_trigger_address_keyed");
            }
        }
    }

    pub async fn reconcile_agent_trigger_gateways(&self) {
        self.key_guessable_agent_addresses();
        // Only the HTTP triggers are copied; the guard ends before any await.
        let desired: BTreeMap<_, _> = self
            .owned
            .session_store
            .read()
            .non_ended_session_refs()
            .flat_map(|session| {
                session
                    .agent_triggers()
                    .iter()
                    .filter(|t| {
                        matches!(t.source(), crate::session::AgentTriggerSource::Http { .. })
                    })
                    .map(|t| {
                        (
                            format!("{}:{}", session.id(), t.id()),
                            (session.id().to_owned(), t.clone()),
                        )
                    })
            })
            .collect();
        {
            let mut gateways = self.owned.agent_trigger_gateways.0.lock().await;
            gateways.children.retain(|key, child| {
                if desired.contains_key(key) {
                    return true;
                }
                if child.id().is_some_and(|pid| pid > 1) {
                    let _ = child.start_kill();
                }
                false
            });
            gateways.retry_at.retain(|key, _| desired.contains_key(key));
            gateways.masked.retain(|key, (room, old)| {
                let kept = desired.contains_key(key);
                if !kept {
                    self.unmask_agent_address(room, old);
                }
                kept
            });
        }
        for (key, (session_id, trigger)) in desired {
            let retry_at = self
                .owned
                .agent_trigger_gateways
                .0
                .lock()
                .await
                .retry_at
                .get(&key)
                .copied()
                .unwrap_or(0);
            if retry_at > crate::session::unix_epoch_ms() {
                continue;
            }
            match self
                .start_agent_trigger_gateway(&session_id, &trigger)
                .await
            {
                Ok(()) => {
                    // Asked of the copy first: nearly always there is nothing to write.
                    if trigger.clone().mark_gateway_started()
                        && self
                            .owned
                            .session_store
                            .write()
                            .mark_agent_gateway_started(&session_id, trigger.id())
                            .unwrap_or(false)
                    {
                        let _ = self.owned.persist_agent_trigger_session(
                            &session_id,
                            "agent_trigger_gateway_started",
                        );
                    }
                }
                Err(error) => {
                    let _ = self.owned.session_store.write().mark_agent_gateway_failed(
                        &session_id,
                        trigger.id(),
                        crate::session::unix_epoch_ms(),
                        error.to_string(),
                    );
                    let _ = self
                        .owned
                        .persist_agent_trigger_session(&session_id, "agent_trigger_gateway_failed");
                }
            }
        }
    }
}

fn resolve_agent_trigger_gateway_entry_from(
    explicit: Option<PathBuf>,
    exe: Option<&Path>,
    is_test_harness: bool,
) -> Result<PathBuf, DaemonError> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path);
        }
        return Err(http_error(
            "This machine is missing the configured local HTTP trigger server; fix CHARIOX_AGENT_TRIGGER_GATEWAY_ENTRY and try again.",
        ));
    }
    if let Some(dir) = exe.and_then(Path::parent) {
        for candidate in [
            dir.join("..").join(AGENT_TRIGGER_GATEWAY_RELATIVE),
            dir.join("agent-trigger-gateway/agent-trigger-main.mjs"),
        ] {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        if !is_test_harness {
            // Developer checkout running from target/{debug,release}/chariox-kernel:
            // prefer the checkout's already-built server over any system-wide install,
            // without ever running pnpm or building on the host.
            if matches!(
                dir.file_name().and_then(|name| name.to_str()),
                Some("debug" | "release")
            ) {
                if let Some(repo_root) = dir.parent().and_then(Path::parent) {
                    for candidate in [
                        repo_root
                            .join("apps/server/dist/agent-trigger-gateway/agent-trigger-main.mjs"),
                        repo_root.join("apps/server/dist/agent-trigger-main.js"),
                    ] {
                        if candidate.is_file() {
                            return Ok(candidate);
                        }
                    }
                }
            }
            let system_entry = Path::new(SYSTEM_AGENT_TRIGGER_GATEWAY_ENTRY);
            if system_entry.is_file() {
                return Ok(system_entry.to_path_buf());
            }
        }
    }
    Err(http_error(
        "This machine is missing the local HTTP trigger server; reinstall or update Chariox and try again.",
    ))
}

fn resolve_agent_trigger_gateway_entry() -> Result<PathBuf, DaemonError> {
    let explicit = std::env::var_os(AGENT_TRIGGER_GATEWAY_ENTRY_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    resolve_agent_trigger_gateway_entry_from(
        explicit,
        exe.as_deref(),
        chariox_kernel_base::is_test_harness(),
    )
}

enum GatewayNodeProbe {
    Supported,
    Unsupported,
    Transient,
}

fn is_deterministic_gateway_exec_error(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        match err.raw_os_error() {
            Some(
                libc::EACCES
                | libc::EPERM
                | libc::ENOEXEC
                | libc::ENOENT
                | libc::ENOTDIR
                | libc::EISDIR
                | libc::ELOOP
                | libc::ENAMETOOLONG,
            ) => true,
            #[cfg(target_os = "linux")]
            Some(libc::ELIBBAD) => true,
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = err;
        false
    }
}

async fn probe_local_gateway_node(node: &Path) -> GatewayNodeProbe {
    use crate::runtime::bounded_process::AsyncBoundedCommandExt as _;
    let output = match tokio::time::timeout(
        NODE_VERSION_PROBE_TIMEOUT,
        Command::new(node)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .bounded_output(),
    )
    .await
    {
        Ok(Ok(output)) => output,
        Ok(Err(error)) if is_deterministic_gateway_exec_error(&error) => {
            return GatewayNodeProbe::Unsupported;
        }
        Ok(Err(_)) | Err(_) => return GatewayNodeProbe::Transient,
    };
    if !output.status.success() {
        return if output.status.code().is_some() {
            GatewayNodeProbe::Unsupported
        } else {
            GatewayNodeProbe::Transient
        };
    }
    let version = String::from_utf8_lossy(&output.stdout);
    if chariox_app_runtime::worker_process::node::NodeRuntime::is_supported_node_version(&version) {
        GatewayNodeProbe::Supported
    } else {
        GatewayNodeProbe::Unsupported
    }
}

pub(super) async fn resolve_local_gateway_node(
    operation: &'static str,
    server_label: &str,
) -> Result<PathBuf, DaemonError> {
    use chariox_app_runtime::worker_process::node::{NodeCandidateSource, NodeRuntime};
    let configured = std::env::var_os("CHARIOX_NODE_BIN")
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    let fail = |message: String| DaemonError::LocalTransport { operation, message };
    match NodeRuntime::trusted_node_candidates_for_kernel() {
        Ok(NodeCandidateSource::Explicit(path)) => match probe_local_gateway_node(&path).await {
            GatewayNodeProbe::Supported => Ok(path),
            GatewayNodeProbe::Transient => {
                tracing::warn!(
                    operation,
                    candidate = %path.display(),
                    "configured Node.js version probe did not finish in time; starting gateway with trusted candidate"
                );
                Ok(path)
            }
            GatewayNodeProbe::Unsupported => {
                tracing::warn!(
                    operation,
                    candidate = %path.display(),
                    "configured Node.js binary does not meet Node.js 22+ requirement"
                );
                Err(fail(format!(
                    "Node.js 22 or newer is needed to start the {server_label}. Update Node.js on this machine and try again."
                )))
            }
        },
        Ok(NodeCandidateSource::Discovered(candidates)) => {
            let mut first_transient = None;
            for candidate in candidates {
                match probe_local_gateway_node(&candidate).await {
                    GatewayNodeProbe::Supported => return Ok(candidate),
                    GatewayNodeProbe::Transient => {
                        if first_transient.is_none() {
                            first_transient = Some(candidate);
                        }
                    }
                    GatewayNodeProbe::Unsupported => {}
                }
            }
            if let Some(candidate) = first_transient {
                tracing::warn!(
                    operation,
                    candidate = %candidate.display(),
                    "Node.js version probe did not finish in time; starting gateway with trusted candidate"
                );
                return Ok(candidate);
            }
            Err(fail(format!(
                "Node.js 22 or newer is needed to start the {server_label}. Install Node.js on this machine and try again."
            )))
        }
        Err(error) if configured => {
            tracing::warn!(
                operation,
                error = ?error,
                "configured Node.js binary is missing, untrusted, or not a native executable"
            );
            Err(fail(format!(
                "Node.js 22 or newer is needed to start the {server_label}. Check the Node.js installation on this machine and try again."
            )))
        }
        Err(_) => Err(fail(format!(
            "Node.js 22 or newer is needed to start the {server_label}. Install Node.js on this machine and try again."
        ))),
    }
}

async fn resolve_agent_trigger_node() -> Result<PathBuf, DaemonError> {
    resolve_local_gateway_node("agent_trigger_http", "local HTTP trigger server").await
}

async fn launch_gateway(
    state: &KernelRuntimeState,
    session: &str,
    trigger: &str,
    port: u16,
) -> Result<Child, DaemonError> {
    let entry = resolve_agent_trigger_gateway_entry()?;
    let node = resolve_agent_trigger_node().await?;
    let mut command = Command::new(node);
    command
        .arg(entry)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .env("HOST", "127.0.0.1")
        .env("PORT", port.to_string())
        .env("CHARIOX_AGENT_TRIGGER_SESSION_ID", session)
        .env("CHARIOX_AGENT_TRIGGER_ID", trigger)
        .env(
            "CHARIOX_KERNEL_URL",
            state
                .owned
                .config_projection
                .snapshot()
                .agent_cli_endpoint(),
        )
        .env("CHARIOX_PUBLICATION_EXIT_ON_STDIN_CLOSE", "1");
    // A kernel that requires its host's token has no laptop token file for the
    // gateway to find: it gets the host token in a file it reads once.
    let credential = chariox_kernel_base::boundary_helpers::configured_kernel_local_auth_token()
        .map(|token| {
            super::workflow_publication_runtime_lifecycle::write_one_shot_private_file(
                "chariox-agent-trigger-auth",
                ".token",
                token.as_bytes(),
            )
        })
        .transpose()
        .map_err(|e| {
            http_error(format!(
                "cannot hand the kernel credential to the gateway: {e}"
            ))
        })?;
    if let Some(path) = &credential {
        command.env(
            chariox_kernel_base::boundary_constants::KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV,
            path,
        );
    }
    let started = start_gateway(command, port, trigger).await;
    if let Some(path) = credential {
        let _ = std::fs::remove_file(path);
    }
    started
}

async fn start_gateway(
    mut command: Command,
    port: u16,
    trigger: &str,
) -> Result<Child, DaemonError> {
    let mut child = command
        .spawn()
        .map_err(|e| http_error(format!("cannot start local HTTP gateway: {e}")))?;
    if child.id().is_none_or(|pid| pid <= 1) {
        return Err(http_error(
            "gateway did not return a valid child process id",
        ));
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().map_err(|e| http_error(e.to_string()))? {
            return Err(http_error(format!(
                "local HTTP gateway exited ({status}); reinstall or update Chariox and try again"
            )));
        }
        if gateway_ready(port, trigger).await {
            return Ok(child);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(http_error(
                "The local HTTP trigger server did not become ready in time; try again.",
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

/// Asks by the trigger's id, never by the address's key: another program may hold the port.
async fn gateway_ready(port: u16, trigger: &str) -> bool {
    tokio::time::timeout(std::time::Duration::from_millis(250), async {
        let mut stream = tokio::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST,port)).await.ok()?;
        stream.write_all(format!("GET /{trigger}/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").as_bytes()).await.ok()?;
        let mut bytes = Vec::new(); stream.take(4096).read_to_end(&mut bytes).await.ok()?;
        let body = String::from_utf8(bytes).ok()?;
        Some(body.starts_with("HTTP/1.1 200") && body.contains(trigger))
    }).await.ok().flatten().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_bundled_gateway_beside_installed_kernel() {
        let root = std::env::temp_dir().join(format!(
            "chariox-atg-resolve-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let kernel = root.join("bin/chariox-kernel");
        let entry = root.join(AGENT_TRIGGER_GATEWAY_RELATIVE);
        std::fs::create_dir_all(kernel.parent().unwrap()).unwrap();
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(&kernel, "").unwrap();
        std::fs::write(&entry, "export {};\n").unwrap();

        let resolved = resolve_agent_trigger_gateway_entry_from(None, Some(&kernel), true).unwrap();
        assert_eq!(
            resolved,
            root.join("bin/..").join(AGENT_TRIGGER_GATEWAY_RELATIVE)
        );

        std::fs::remove_file(&entry).unwrap();
        let err = resolve_agent_trigger_gateway_entry_from(None, Some(&kernel), true).unwrap_err();
        assert!(
            err.to_string()
                .contains("This machine is missing the local HTTP trigger server"),
            "unexpected error: {err}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn explicit_gateway_entry_fails_closed_when_missing() {
        let missing = std::env::temp_dir().join("chariox-nonexistent-agent-trigger-main.mjs");
        let err = resolve_agent_trigger_gateway_entry_from(Some(missing), None, true).unwrap_err();
        assert!(
            err.to_string()
                .contains("CHARIOX_AGENT_TRIGGER_GATEWAY_ENTRY"),
            "unexpected error: {err}"
        );
    }
}
