//! Hot reload handover for blocking MCP HTTP tool calls (`request_popup`, blocking secret cards,
//! action cards): keeps the accepted TCP connection open across `exec` so the successor kernel
//! delivers the person's answer on the exact HTTP/1.1 response the provider is still waiting on.
#[cfg(unix)]
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::sync::Arc;
#[cfg(unix)]
use std::sync::Mutex;

use serde_json::Value;

use crate::error::{runtime_tool as tool_errors, DaemonError};
use crate::transport::runtime_tools::RuntimeToolResult;

use super::{tool_content, JSON_RPC_VERSION};

#[cfg(unix)]
enum McpConnectionState {
    /// The socket belongs to the active connection task; `ConnectionFdGuard` transitions it to
    /// `Closed` before the underlying `TcpStream` drops.
    Open(RawFd),
    /// A duplicate descriptor was handed to `hot_reload::PREPARED`; the old connection task must
    /// drop without writing any HTTP response bytes.
    HandedOver,
    Closed,
}

/// Coordinates handing off a live MCP HTTP/1.1 connection's TCP socket during `SIGUSR2`.
pub(crate) struct McpConnectionHandover {
    #[cfg(unix)]
    state: Mutex<McpConnectionState>,
}

impl std::fmt::Debug for McpConnectionHandover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpConnectionHandover")
            .field("handed_over", &self.is_handed_over())
            .finish()
    }
}

impl McpConnectionHandover {
    #[cfg(unix)]
    pub(crate) fn new(raw_fd: RawFd) -> Self {
        Self {
            state: Mutex::new(McpConnectionState::Open(raw_fd)),
        }
    }

    #[cfg(not(unix))]
    pub(crate) fn new() -> Self {
        Self {}
    }

    /// Duplicates the live TCP socket fd under the state mutex so the OS socket stays open even
    /// after hyper drops its own descriptor during shutdown.
    #[cfg(unix)]
    pub(crate) fn dup_for_handover(&self) -> Option<OwnedFd> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let McpConnectionState::Open(raw_fd) = *state else {
            return None;
        };
        // F_DUPFD_CLOEXEC keeps unrelated child processes from inheriting it; `hot_reload::replace_program`
        // clears CLOEXEC right before `exec`.
        let copy = unsafe { libc::fcntl(raw_fd, libc::F_DUPFD_CLOEXEC, 3) };
        if copy < 0 {
            return None;
        }
        *state = McpConnectionState::HandedOver;
        // SAFETY: `copy` is a newly created duplicate descriptor owned here.
        Some(unsafe { OwnedFd::from_raw_fd(copy) })
    }

    pub(crate) fn is_handed_over(&self) -> bool {
        #[cfg(unix)]
        {
            matches!(
                *self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                McpConnectionState::HandedOver
            )
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    fn close(&self) {
        #[cfg(unix)]
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(*state, McpConnectionState::Open(_)) {
                *state = McpConnectionState::Closed;
            }
        }
    }
}

/// Must be declared *after* the `TcpStream` / hyper `connection` so Rust drops it *before* the
/// socket fd closes, eliminating any fd-reuse race in `dup_for_handover`.
pub(crate) struct ConnectionFdGuard(Arc<McpConnectionHandover>);

impl ConnectionFdGuard {
    pub(crate) fn new(connection: Arc<McpConnectionHandover>) -> Self {
        Self(connection)
    }
}

impl Drop for ConnectionFdGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Active MCP `tools/call` context propagated into blocking card dispatch.
#[derive(Clone, Debug)]
pub(crate) struct McpCallContext {
    pub(crate) connection: Arc<McpConnectionHandover>,
    pub(crate) json_rpc_id: Value,
    pub(crate) tool_name: String,
}

tokio::task_local! {
    pub(super) static CURRENT_MCP_CALL: McpCallContext;
}

pub(crate) fn current_mcp_call() -> Option<McpCallContext> {
    CURRENT_MCP_CALL.try_with(Clone::clone).ok()
}

/// Writes the MCP JSON-RPC 2.0 HTTP/1.1 response for a blocking tool call adopted across a hot
/// reload, using the same tool content encoding as live `mcp_server::handle_json_rpc_value`.
#[cfg(unix)]
pub(crate) async fn write_adopted_tool_call_response(
    stream: &mut tokio::net::TcpStream,
    json_rpc_id: Value,
    result: Result<RuntimeToolResult, DaemonError>,
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt as _;

    let rpc = match result {
        Ok(result) => {
            let (content, structured_content) =
                tool_content::runtime_tool_content_ordered(result.payload, &[]);
            serde_json::json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": json_rpc_id,
                "result": {
                    "content": content,
                    "structuredContent": structured_content,
                    "isError": !result.ok,
                }
            })
        }
        Err(error) => serde_json::json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": json_rpc_id,
            "error": {
                "code": -32000,
                "message": tool_errors::message(&error),
            }
        }),
    };
    let body = serde_json::to_vec(&rpc).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await?;
    let _ = stream.shutdown().await;
    Ok(())
}
