// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-10/MP-11: loopback gateways have the kernel's lifetime, never a relay tunnel.
use super::agent_trigger_http::http_error;
use super::*;
use crate::runtime::bounded_process::{AsyncBoundedCommandExt as _, Work};
use crate::session::AgentTrigger;
use std::collections::BTreeMap;
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

#[derive(Clone, Default)]
pub(super) struct AgentTriggerGatewayStore(Arc<tokio::sync::Mutex<GatewayState>>);
#[derive(Default)]
struct GatewayState {
    children: BTreeMap<String, Child>,
    /// The Room and the key of each address, as it is masked in that Room's history.
    masked: BTreeMap<String, (String, String)>,
    retry_at: BTreeMap<String, u64>,
}

impl KernelRuntimeState {
    pub(super) async fn start_agent_trigger_gateway(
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
    pub(super) async fn restart_agent_trigger_gateway(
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
    pub(super) fn key_guessable_agent_addresses(&self) {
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

    pub(super) async fn reconcile_agent_trigger_gateways(&self) {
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

async fn launch_gateway(
    state: &KernelRuntimeState,
    session: &str,
    trigger: &str,
    port: u16,
) -> Result<Child, DaemonError> {
    let cli = super::workflow_publication_runtime_lifecycle::resolve_chariox_cli_bin()?;
    // A cold checkout may need a build. Finish it before the HTTP readiness
    // budget starts, rather than killing its launcher while pnpm is still running.
    let prepared = Command::new(&cli)
        .arg("serve")
        .arg("prepare")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .status_for(Work::Mutation)
        .await
        .map_err(|e| http_error(format!("cannot prepare local HTTP gateway: {e}")))?;
    if !prepared.success() {
        return Err(http_error(format!(
            "local HTTP gateway build failed ({prepared}); run chariox-cli serve prepare and retry"
        )));
    }
    let mut command = Command::new(cli);
    command
        .arg("serve")
        .arg("agent-trigger")
        .arg(session)
        .arg(trigger)
        .arg(port.to_string())
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--kernel-url")
        .arg(
            state
                .owned
                .config_projection
                .snapshot()
                .kernel_websocket_origin(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .env("CHARIOX_PUBLICATION_EXIT_ON_STDIN_CLOSE", "1");
    // A kernel that requires its host's token has no laptop token file for the
    // gateway to find: it gets the host token in a file it reads once.
    let credential = crate::runtime_transport::configured_kernel_local_auth_token()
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
            crate::runtime_transport::KERNEL_LOCAL_AUTH_TOKEN_FILE_ENV,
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
            return Err(http_error(format!("local HTTP gateway exited ({status}); check the server build and recreate the trigger")));
        }
        if gateway_ready(port, trigger).await {
            return Ok(child);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(http_error(
                "local HTTP gateway did not become ready; check the server build and loopback port",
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
