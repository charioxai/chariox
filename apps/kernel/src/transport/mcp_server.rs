use crate::error::runtime_tool as tool_errors;
use std::convert::Infallible;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{combinators::UnsyncBoxBody, BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, ORIGIN};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::TcpListener;

#[cfg(not(unix))]
use crate::config::ListenPort;
use crate::error::DaemonError;
use crate::runtime::router::CommandRouter;

const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
const JSON_RPC_VERSION: &str = "2.0";

type HttpBody = UnsyncBoxBody<Bytes, Infallible>;

mod antigravity_names;
mod antigravity_schemas;
mod catalog;
mod catalog_stream;
#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod catalog_stream_tests;
pub(crate) use crate::runtime::state::mcp_handover as handover;
pub use handover::{ConnectionFdGuard, McpCallContext, McpConnectionHandover};
mod lean_tools;

pub use lean_tools::LeanLoads;
mod terminal_pane;
pub(crate) use crate::runtime::state::mcp_tool_content as tool_content;
#[cfg(test)]
pub use terminal_pane::test_pause as terminal_pane_test_pause;
mod tool_loading;

#[cfg(all(test, feature = "test-group-surface"))]
pub fn catalog_changed() {
    catalog::changed();
}

fn with_on_demand_room_tools(
    router: &CommandRouter,
    mut tools: Vec<crate::transport::runtime_tools::RuntimeToolSpec>,
) -> Vec<crate::transport::runtime_tools::RuntimeToolSpec> {
    if router.runtime_state().room_agent_tools_enabled()
        && tools
            .iter()
            .any(|existing| existing.name == "chariox.events.inbox")
    {
        for spec in crate::transport::runtime_tools::on_demand_agent_event_tool_specs() {
            if !tools.iter().any(|existing| existing.name == spec.name) {
                tools.push(spec);
            }
        }
    }
    tools
}

fn with_on_demand_room_listing(
    router: &CommandRouter,
    listing: Option<Vec<(String, String, Value)>>,
) -> Option<Vec<(String, String, Value)>> {
    listing.map(|mut tools| {
        if router.runtime_state().room_agent_tools_enabled()
            && tools
                .iter()
                .any(|existing| existing.0 == "chariox.events.inbox")
        {
            for spec in crate::transport::runtime_tools::on_demand_agent_event_tool_specs() {
                if !tools.iter().any(|existing| existing.0 == spec.name) {
                    tools.push((spec.name, spec.description, spec.input_schema));
                }
            }
        }
        tools
    })
}

pub async fn bind_mcp_http_server(router: &CommandRouter) -> Result<TcpListener, DaemonError> {
    let (bind_host, bind_port) = router.runtime_mcp_bind_address();
    let failed = |error: std::io::Error| DaemonError::LocalTransport {
        operation: "bind runtime mcp",
        message: error.to_string(),
    };
    // Agents' tool calls during a hot reload wait for the new program.
    #[cfg(unix)]
    let listener = crate::hot_reload::tcp_listener("runtime_mcp", &bind_host, bind_port)
        .and_then(|listener| {
            listener.set_nonblocking(true)?;
            TcpListener::from_std(listener)
        })
        .map_err(failed)?;
    #[cfg(not(unix))]
    let listener = match bind_port {
        ListenPort::Exact(port) => TcpListener::bind((bind_host.as_str(), port)).await,
        ListenPort::PreferredElseAny(port) => {
            match TcpListener::bind((bind_host.as_str(), port)).await {
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                    TcpListener::bind((bind_host.as_str(), 0)).await
                }
                bound => bound,
            }
        }
    }
    .map_err(failed)?;
    let port = listener.local_addr().map_err(failed)?.port();
    router.publish_runtime_mcp_port(port).await;
    Ok(listener)
}

pub async fn run_mcp_http_server_on_listener(
    router: Arc<CommandRouter>,
    listener: TcpListener,
) -> Result<(), DaemonError> {
    // Dropping/aborting this server closes notification streams as well as the
    // listener; streams never retain a strong CommandRouter indefinitely.
    let (_lifetime, shutdown) = tokio::sync::watch::channel(());
    let catalogs = Arc::new(catalog::CatalogMonitor::new());
    let watching = Arc::clone(&catalogs).watch(Arc::clone(&router));
    tokio::pin!(watching);
    let health = router.transport_health_store();
    loop {
        // Accepting never waits for catalog work: a provider that cannot
        // connect within its own timeout starts its turn without tools.
        let (stream, _) = tokio::select! {
            accepted = super::listener_admission::accept_with_backoff(&listener, &health, "runtime mcp") => accepted,
            never = &mut watching => match never {},
        };
        let router = Arc::clone(&router);
        let catalogs = Arc::clone(&catalogs);
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            #[cfg(unix)]
            let conn_handover = {
                use std::os::fd::AsRawFd as _;
                Arc::new(McpConnectionHandover::new(stream.as_raw_fd()))
            };
            #[cfg(not(unix))]
            let conn_handover = Arc::new(McpConnectionHandover::new());
            let io = TokioIo::new(stream);
            let stopped = shutdown.clone();
            let service_handover = Arc::clone(&conn_handover);
            let service = service_fn(move |request| {
                let router = Arc::clone(&router);
                let catalogs = Arc::clone(&catalogs);
                let shutdown = shutdown.clone();
                let conn_handover = Arc::clone(&service_handover);
                async move {
                    handle_http_request(router, catalogs, request, shutdown, conn_handover).await
                }
            });
            serve_mcp_http_connection(io, service, conn_handover, stopped).await;
        });
    }
}

async fn serve_mcp_http_connection<I, S>(
    io: I,
    service: S,
    conn_handover: Arc<McpConnectionHandover>,
    mut stopped: tokio::sync::watch::Receiver<()>,
) where
    I: hyper::rt::Read + hyper::rt::Write + Unpin + 'static,
    S: hyper::service::HttpService<Incoming, ResBody = HttpBody>,
    S::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let connection = http1::Builder::new().serve_connection(io, service);
    tokio::pin!(connection);
    // Declare AFTER `tokio::pin!(connection)` (which re-binds `connection` on the stack) so Rust
    // drops `_invalidate_fd` and marks `McpConnectionState::Closed` before `connection` closes its
    // underlying `TcpStream` fd.
    let _invalidate_fd = ConnectionFdGuard::new(Arc::clone(&conn_handover));
    tokio::select! {
        _ = &mut connection => {},
        _ = stopped.changed() => {
            if !conn_handover.is_handed_over() {
                connection.as_mut().graceful_shutdown();
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), connection).await;
            }
        }
    }
}

async fn handle_http_request(
    router: Arc<CommandRouter>,
    catalogs: Arc<catalog::CatalogMonitor>,
    request: Request<Incoming>,
    shutdown: tokio::sync::watch::Receiver<()>,
    conn_handover: Arc<McpConnectionHandover>,
) -> Result<Response<HttpBody>, Infallible> {
    let response = match crate::runtime::cpu_attribution::instrument_future(
        crate::runtime::cpu_attribution::CpuSubsystem::Mcp,
        handle_http_request_inner(router, catalogs, request, shutdown, conn_handover),
    )
    .await
    {
        Ok(response) => response,
        Err(error) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("runtime MCP server error: {error}"),
        ),
    };
    Ok(response)
}

async fn handle_http_request_inner(
    router: Arc<CommandRouter>,
    catalogs: Arc<catalog::CatalogMonitor>,
    request: Request<Incoming>,
    shutdown: tokio::sync::watch::Receiver<()>,
    conn_handover: Arc<McpConnectionHandover>,
) -> Result<Response<HttpBody>, DaemonError> {
    // Operators reverse-proxy only this public path. MCP retains its existing
    // bind address and authentication; directory discovery needs no run token.
    if request.uri().path() == "/.well-known/http-message-signatures-directory" {
        if *request.method() != Method::GET {
            return Ok(empty_response(StatusCode::METHOD_NOT_ALLOWED));
        }
        let authority = request
            .headers()
            .get(hyper::header::HOST)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let (body, headers) = router.web_bot_auth_directory(authority)?;
        let mut response = Response::builder()
            .status(StatusCode::OK)
            .header(
                CONTENT_TYPE,
                "application/http-message-signatures-directory+json",
            )
            .header(hyper::header::CACHE_CONTROL, "no-store");
        for (name, value) in headers {
            response = response.header(name, value);
        }
        return response
            .body(Full::new(Bytes::from(body)).boxed_unsync())
            .map_err(|_| DaemonError::LocalTransport {
                operation: "web_bot_auth_directory",
                message: "directory response encoding failed".into(),
            });
    }
    if let Some(origin) = request.headers().get(ORIGIN) {
        if !origin.to_str().ok().is_some_and(valid_runtime_origin) {
            return Ok(text_response(
                StatusCode::FORBIDDEN,
                "invalid origin".to_string(),
            ));
        }
    }

    if let Some(name) = request.uri().path().strip_prefix("/mcp/proxy/") {
        return handle_proxy_json_rpc_request(router, name.to_string(), request).await;
    }

    if request.uri().path() != "/mcp" {
        return Ok(text_response(
            StatusCode::NOT_FOUND,
            "not found".to_string(),
        ));
    }
    match *request.method() {
        Method::GET => {
            // Only notification streams need a catalog baseline. The provider
            // must be able to initialize while a catalog worker is busy.
            if let Some(token) = parse_bearer_token(request.headers()) {
                catalogs.seed(&router, &token).await;
            }
            Ok(catalog_notification_stream(
                router,
                &catalogs,
                request.headers(),
                shutdown,
            ))
        }
        Method::POST => handle_json_rpc_request(router, request, conn_handover).await,
        Method::DELETE => Ok(empty_response(StatusCode::METHOD_NOT_ALLOWED)),
        _ => Ok(empty_response(StatusCode::METHOD_NOT_ALLOWED)),
    }
}

/// One authenticated GET stream carries both invalidation sources. The
/// run-scoped stream admits the connection (run identity, stream capacity,
/// server shutdown) and signals runtime catalog refreshes; the registry stream
/// forwards the catalog monitor's changes to this token's listing. Both
/// open with an immediate frame, delivered together, and the merged stream
/// closes with the run-scoped one.
fn catalog_notification_stream(
    router: Arc<CommandRouter>,
    catalogs: &catalog::CatalogMonitor,
    headers: &hyper::HeaderMap,
    shutdown: tokio::sync::watch::Receiver<()>,
) -> Response<HttpBody> {
    use futures_util::{stream, StreamExt};

    let pane_shutdown = shutdown.clone();
    let scoped = catalog_stream::open(Arc::clone(&router), headers, shutdown);
    if scoped.status() != StatusCode::OK {
        return scoped;
    }
    let pane = terminal_pane::stream(Arc::clone(&router), headers, pane_shutdown);
    let registry = catalog::stream_response(catalogs, headers);
    if registry.status() != StatusCode::OK {
        return scoped;
    }
    let (parts, scoped) = scoped.into_parts();
    let scoped = http_body_util::BodyStream::new(scoped);
    let registry = http_body_util::BodyStream::new(registry.into_body());
    let body = stream::once(async move {
        let ((scoped_opening, scoped), (registry_opening, registry)) =
            futures_util::future::join(scoped.into_future(), registry.fuse().into_future()).await;
        let scoped_opening = scoped_opening?;
        let mut opening = bytes::BytesMut::new();
        for frame in [Some(scoped_opening), registry_opening]
            .into_iter()
            .flatten()
        {
            if let Ok(Ok(data)) = frame.map(hyper::body::Frame::into_data) {
                opening.extend_from_slice(&data);
            }
        }
        let rest = stream::select(
            scoped.map(Some).chain(stream::once(async { None })),
            registry.map(Some),
        )
        .take_while(|frame| std::future::ready(frame.is_some()))
        .filter_map(std::future::ready);
        // A provider terminal's pane rides the same stream; it ends with the run's binding.
        let rest = match pane {
            Some(pane) => stream::select(rest, pane).boxed(),
            None => rest.boxed(),
        };
        Some(
            stream::once(async move { Ok(hyper::body::Frame::data(opening.freeze())) }).chain(rest),
        )
    })
    .filter_map(std::future::ready)
    .flatten();
    Response::from_parts(parts, http_body_util::StreamBody::new(body).boxed_unsync())
}

fn valid_runtime_origin(origin: &str) -> bool {
    url::Url::parse(origin).ok().is_some_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

async fn handle_proxy_json_rpc_request(
    router: Arc<CommandRouter>,
    name: String,
    request: Request<Incoming>,
) -> Result<Response<HttpBody>, DaemonError> {
    if request.method() != Method::POST {
        return Ok(empty_response(StatusCode::METHOD_NOT_ALLOWED));
    }
    let auth_token =
        parse_bearer_token(request.headers()).ok_or_else(|| DaemonError::LocalTransport {
            operation: "mcp_proxy_auth",
            message: "missing or invalid bearer token".to_string(),
        });
    let auth_token = match auth_token {
        Ok(token) => token,
        Err(_) => {
            return Ok(text_response(
                StatusCode::UNAUTHORIZED,
                "unauthorized".to_string(),
            ))
        }
    };
    let body = request
        .into_body()
        .collect()
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "mcp_proxy_read_body",
            message: error.to_string(),
        })?
        .to_bytes();
    let payload =
        serde_json::from_slice::<Value>(&body).map_err(|error| DaemonError::LocalTransport {
            operation: "mcp_proxy_parse_json",
            message: error.to_string(),
        })?;
    let id = payload.get("id").cloned();
    if id.is_none()
        && payload
            .get("method")
            .and_then(Value::as_str)
            .is_some_and(|method| method.starts_with("notifications/"))
    {
        return Ok(empty_response(StatusCode::ACCEPTED));
    }
    let is_tools_list = payload.get("method").and_then(Value::as_str) == Some("tools/list");
    match router
        .dispatch_authenticated_mcp_proxy_call(&auth_token, &name, payload)
        .await
    {
        Ok(mut response) => {
            if is_tools_list && antigravity_names::is_antigravity_run(&router, &auth_token) {
                antigravity_schemas::normalize_proxy_tools_list_response(&mut response);
            }
            Ok(json_response(StatusCode::OK, response))
        }
        Err(error) => Ok(json_rpc_error_response(
            id,
            -32000,
            &tool_errors::message(&error),
        )),
    }
}

async fn handle_json_rpc_request(
    router: Arc<CommandRouter>,
    request: Request<Incoming>,
    conn_handover: Arc<McpConnectionHandover>,
) -> Result<Response<HttpBody>, DaemonError> {
    let auth_token =
        parse_bearer_token(request.headers()).ok_or_else(|| DaemonError::LocalTransport {
            operation: "runtime_mcp_auth",
            message: "missing or invalid bearer token".to_string(),
        });
    let auth_token = match auth_token {
        Ok(token) => token,
        Err(_) => {
            return Ok(text_response(
                StatusCode::UNAUTHORIZED,
                "unauthorized".to_string(),
            ))
        }
    };
    let body = request
        .into_body()
        .collect()
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "runtime_mcp_read_body",
            message: error.to_string(),
        })?
        .to_bytes();
    let payload =
        serde_json::from_slice::<Value>(&body).map_err(|error| DaemonError::LocalTransport {
            operation: "runtime_mcp_parse_json",
            message: error.to_string(),
        })?;
    handle_json_rpc_value_with_handover(router, &auth_token, payload, Some(conn_handover)).await
}

#[cfg(test)]
pub async fn handle_json_rpc_value(
    router: Arc<CommandRouter>,
    auth_token: &str,
    payload: Value,
) -> Result<Response<HttpBody>, DaemonError> {
    handle_json_rpc_value_with_handover(router, auth_token, payload, None).await
}

async fn handle_json_rpc_value_with_handover(
    router: Arc<CommandRouter>,
    auth_token: &str,
    payload: Value,
    conn_handover: Option<Arc<McpConnectionHandover>>,
) -> Result<Response<HttpBody>, DaemonError> {
    if terminal_pane::is_dialog_answer(&payload) {
        terminal_pane::answer(router, auth_token, &payload).await;
        return Ok(empty_response(StatusCode::ACCEPTED));
    }
    let Some(method) = payload.get("method").and_then(Value::as_str) else {
        return Ok(json_rpc_error_response(
            payload.get("id").cloned(),
            -32600,
            "invalid request",
        ));
    };
    let id = payload.get("id").cloned();
    if id.is_none() {
        return Ok(empty_response(StatusCode::ACCEPTED));
    }

    match method {
        "initialize" => {
            let protocol_version = payload
                .get("params")
                .and_then(|params| params.get("protocolVersion"))
                .and_then(Value::as_str)
                .filter(|version| matches!(*version, "2025-03-26" | "2025-06-18" | "2025-11-25"))
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            let instructions = if antigravity_names::is_antigravity_run(&router, auth_token) {
                Some(antigravity_names::SERVER_INSTRUCTIONS)
            } else {
                lean_tools::LeanListing::for_run(&router, auth_token)
                    .map(|lean| lean.instructions())
            };
            let mut result = serde_json::json!({
                        "protocolVersion": protocol_version,
                        "capabilities": {
                            "tools": {
                                "listChanged": true
                            },
                            "resources": {
                                "subscribe": false,
                                "listChanged": false
                            },
                            "prompts": {
                                "listChanged": false
                            }
                        },
                        "serverInfo": {
                            "name": "chariox-runtime",
                            "version": env!("CARGO_PKG_VERSION"),
                        }
            });
            if let Some(instructions) = instructions {
                result["instructions"] = Value::from(instructions);
            }
            Ok(json_response(
                StatusCode::OK,
                serde_json::json!({
                    "jsonrpc": JSON_RPC_VERSION,
                    "id": id,
                    "result": result
                }),
            ))
        }
        "tools/list" => {
            let changes = router.runtime_mcp_catalog_changes();
            let captured = router.runtime_mcp_catalog_run(auth_token).and_then(|run| {
                changes
                    .revision(run.id())
                    .map(|revision| (run.id().to_owned(), revision))
            });
            let (tools, granted) = router
                .runtime_tool_catalog_for_auth_token_async(auth_token.to_owned())
                .await?;
            let tools = tool_loading::without_alias_twins(tools);
            let tools = match lean_tools::LeanListing::for_run(&router, auth_token) {
                Some(lean) => lean.view_with_granted(
                    auth_token,
                    with_on_demand_room_tools(&router, tools),
                    &granted,
                ),
                None => tools,
            };
            router
                .runtime_state()
                .observe_call_tools(auth_token, &tools);
            let tools = if antigravity_names::is_antigravity_run(&router, auth_token) {
                antigravity_schemas::normalize_tool_specs(antigravity_names::encode_tool_specs(
                    tools,
                ))
            } else {
                tools
            };
            // An invalidation during discovery cannot be acknowledged by an
            // older list. Record only successful discovery for the same run.
            if let Some((run_id, revision)) = captured {
                if router
                    .runtime_mcp_catalog_run(auth_token)
                    .is_some_and(|run| run.id() == run_id)
                {
                    changes.observed(&run_id, revision);
                }
            }
            Ok(json_response(
                StatusCode::OK,
                serde_json::json!({
                    "jsonrpc": JSON_RPC_VERSION,
                    "id": id,
                    "result": {
                        "tools": tools
                            .into_iter()
                            .map(|tool| {
                                serde_json::json!({
                                    "name": tool.name,
                                    "description": tool.description,
                                    "inputSchema": crate::transport::runtime_tools::normalize_provider_tool_input_schema(tool.input_schema),
                                })
                            })
                            .collect::<Vec<_>>()
                    }
                }),
            ))
        }
        "resources/list" => Ok(json_response(
            StatusCode::OK,
            serde_json::json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": id,
                "result": {
                    "resources": []
                }
            }),
        )),
        "resources/templates/list" => Ok(json_response(
            StatusCode::OK,
            serde_json::json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": id,
                "result": {
                    "resourceTemplates": []
                }
            }),
        )),
        "prompts/list" => Ok(json_response(
            StatusCode::OK,
            serde_json::json!({
                "jsonrpc": JSON_RPC_VERSION,
                "id": id,
                "result": {
                    "prompts": []
                }
            }),
        )),
        "tools/call" => {
            let params = payload.get("params").cloned().unwrap_or(Value::Null);
            let Some(requested_tool_name) = params.get("name").and_then(Value::as_str) else {
                return Ok(json_rpc_error_response(id, -32602, "missing tool name"));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| serde_json::json!({}));
            let lean = lean_tools::LeanListing::for_run(&router, auth_token);
            let previous_catalog = match &lean {
                Some(lean) => lean.view_listing_with_granted(
                    auth_token,
                    catalog::listing_with_granted(&router, auth_token)
                        .await
                        .and_then(|(listing, granted)| {
                            with_on_demand_room_listing(&router, Some(listing))
                                .map(|listing| (listing, granted))
                        }),
                ),
                None => catalog::listing(&router, auth_token).await,
            };
            let resolved_tool_name = if antigravity_names::is_antigravity_run(&router, auth_token) {
                let resolved_from_cached = previous_catalog.as_deref().and_then(|entries| {
                    let names: Vec<&str> = entries.iter().map(|entry| entry.0.as_str()).collect();
                    antigravity_names::resolve_canonical_name(
                        requested_tool_name,
                        &names,
                        lean.is_some().then_some(lean_tools::FIND_TOOL),
                    )
                });
                match resolved_from_cached {
                    Some(canonical) => canonical,
                    None => {
                        let authoritative = with_on_demand_room_tools(
                            &router,
                            router
                                .runtime_tool_specs_for_auth_token_async(auth_token.to_owned())
                                .await
                                .map(tool_loading::without_alias_twins)?,
                        );
                        let names: Vec<&str> = authoritative
                            .iter()
                            .map(|spec| spec.name.as_str())
                            .collect();
                        antigravity_names::resolve_canonical_name(
                            requested_tool_name,
                            &names,
                            lean.is_some().then_some(lean_tools::FIND_TOOL),
                        )
                        .unwrap_or_else(|| requested_tool_name.to_owned())
                    }
                }
            } else {
                requested_tool_name.to_owned()
            };
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            let is_antigravity_wire = antigravity_names::is_antigravity_run(&router, auth_token);
            let mut effective_tool_name = resolved_tool_name;
            let mut effective_arguments = arguments;
            let precomputed_find = match &lean {
                Some(lean) if effective_tool_name == lean_tools::FIND_TOOL => {
                    let catalog = with_on_demand_room_tools(
                        &router,
                        router
                            .runtime_tool_specs_for_auth_token_async(auth_token.to_owned())
                            .await
                            .map(tool_loading::without_alias_twins)?,
                    );
                    match lean.handle(auth_token, &effective_arguments, &catalog) {
                        Ok(lean_tools::LeanFindAction::Response(mut payload)) => {
                            #[cfg(any(
                                target_os = "macos",
                                all(target_os = "linux", target_env = "gnu")
                            ))]
                            {
                                let state = router.runtime_state().clone();
                                let token = auth_token.to_owned();
                                let (switched_off, available_apps) =
                                    tokio::task::spawn_blocking(move || {
                                        (
                                            state.switched_off_app_notes_for_auth_token(&token),
                                            state.available_app_hints_for_auth_token(&token),
                                        )
                                    })
                                    .await
                                    .unwrap_or_default();
                                attach_switched_off_find_notes(
                                    &mut payload,
                                    &effective_arguments,
                                    &switched_off,
                                );
                                attach_available_app_find_hints(
                                    &mut payload,
                                    &effective_arguments,
                                    &available_apps,
                                    is_antigravity_wire,
                                );
                            }
                            Some(Ok(crate::transport::runtime_tools::RuntimeToolResult {
                                ok: true,
                                payload,
                            }))
                        }
                        Ok(lean_tools::LeanFindAction::Call {
                            tool_name: target_name,
                            arguments: target_arguments,
                        }) => {
                            effective_tool_name = target_name;
                            effective_arguments = target_arguments;
                            None
                        }
                        Err((code, message)) => {
                            #[cfg(any(
                                target_os = "macos",
                                all(target_os = "linux", target_env = "gnu")
                            ))]
                            if effective_arguments.get("call").is_some() {
                                let state = router.runtime_state().clone();
                                let token = auth_token.to_owned();
                                let (switched_off, available_apps) =
                                    tokio::task::spawn_blocking(move || {
                                        (
                                            state.switched_off_app_notes_for_auth_token(&token),
                                            state.available_app_hints_for_auth_token(&token),
                                        )
                                    })
                                    .await
                                    .unwrap_or_default();
                                if let Some(off_message) =
                                    switched_off_call_note(&effective_arguments, &switched_off)
                                {
                                    return Ok(json_rpc_error_response(id, code, &off_message));
                                }
                                if let Some(hint_message) = available_app_call_hint(
                                    &effective_arguments,
                                    &available_apps,
                                    is_antigravity_wire,
                                ) {
                                    return Ok(json_rpc_error_response(id, code, &hint_message));
                                }
                            }
                            return Ok(json_rpc_error_response(id, code, &message));
                        }
                    }
                }
                _ => None,
            };
            let tool_name = effective_tool_name.as_str();
            let result = match precomputed_find {
                Some(result) => result,
                None => match conn_handover {
                    Some(connection) => {
                        handover::CURRENT_MCP_CALL
                            .scope(
                                McpCallContext {
                                    connection,
                                    json_rpc_id: id.clone().unwrap_or(Value::Null),
                                    tool_name: tool_name.to_owned(),
                                },
                                router.dispatch_authenticated_runtime_tool_call(
                                    auth_token,
                                    tool_name,
                                    effective_arguments,
                                ),
                            )
                            .await
                    }
                    None => {
                        router
                            .dispatch_authenticated_runtime_tool_call(
                                auth_token,
                                tool_name,
                                effective_arguments,
                            )
                            .await
                    }
                },
            };
            match result {
                // Claude Code's `--permission-prompt-tool` contract: the result
                // is exactly one text block holding the JSON-stringified
                // decision. No `structuredContent`: Claude Code may forward
                // that in place of the text block. Skill instruction bodies
                // and discovery use one text block: exporting both forms can
                // duplicate instruction bodies or the bounded metadata page
                // in a provider's context (MP-08 / MP-10 / MP-11).
                Ok(result)
                    if result.ok
                        && (tool_name
                            == crate::transport::runtime_tools::PERMISSION_PROMPT_TOOL
                            || crate::transport::runtime_tools::canonical_skill_tool_name(
                                tool_name,
                            )
                            .is_some()) =>
                {
                    let after = match &lean {
                        Some(lean) => lean.view_listing_with_granted(
                            auth_token,
                            catalog::listing_with_granted(&router, auth_token)
                                .await
                                .and_then(|(listing, granted)| {
                                    with_on_demand_room_listing(&router, Some(listing))
                                        .map(|listing| (listing, granted))
                                }),
                        ),
                        None => catalog::listing(&router, auth_token).await,
                    };
                    let changed = previous_catalog != after;
                    Ok(catalog::tool_response(
                        changed,
                        serde_json::json!({
                            "jsonrpc": JSON_RPC_VERSION,
                            "id": id,
                            "result": {
                                "content": [{
                                    "type": "text",
                                    "text": result.payload.to_string(),
                                }],
                            }
                        }),
                    ))
                }
                Ok(result) => {
                    let first_keys: &[&str] = if tool_name.ends_with("wakes")
                        && crate::transport::runtime_tools::canonical_agent_event_tool_name(
                            tool_name,
                        ) == Some("chariox.events.wakes")
                    {
                        &["scheduler", "now_ms"]
                    } else if crate::transport::runtime_tools::canonical_agent_messaging_tool_name(
                        tool_name,
                    ) == Some(crate::transport::runtime_tools::LIST_SESSION_AGENTS_TOOL)
                    {
                        &["agents", "session_id", "focused_agent_id"]
                    } else {
                        &[]
                    };
                    let (content, structured_content) =
                        tool_content::runtime_tool_content_ordered(result.payload, first_keys);
                    let after = match &lean {
                        Some(lean) => lean.view_listing_with_granted(
                            auth_token,
                            catalog::listing_with_granted(&router, auth_token)
                                .await
                                .and_then(|(listing, granted)| {
                                    with_on_demand_room_listing(&router, Some(listing))
                                        .map(|listing| (listing, granted))
                                }),
                        ),
                        None => catalog::listing(&router, auth_token).await,
                    };
                    let changed = previous_catalog != after;
                    Ok(catalog::tool_response(
                        changed,
                        serde_json::json!({
                            "jsonrpc": JSON_RPC_VERSION,
                            "id": id,
                            "result": {
                                "content": content,
                                "structuredContent": structured_content,
                                "isError": !result.ok,
                            }
                        }),
                    ))
                }
                Err(error) => Ok(json_rpc_error_response(
                    id,
                    -32000,
                    &tool_errors::message(&error),
                )),
            }
        }
        _ => Ok(json_rpc_error_response(id, -32601, "method not found")),
    }
}

// MP-08 / MP-10 / MP-11: exercise both real MCP encodings without widening production visibility.
#[cfg(test)]
pub fn runtime_tool_content_for_test(payload: Value) -> (Vec<Value>, Value) {
    tool_content::runtime_tool_content(payload)
}

fn parse_bearer_token(headers: &hyper::HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?.trim();
    value
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
}

fn empty_response(status: StatusCode) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .body(Full::new(Bytes::new()).boxed_unsync())
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed_unsync()))
}

fn text_response(status: StatusCode, body: String) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from(body)).boxed_unsync())
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed_unsync()))
}

fn json_response(status: StatusCode, value: Value) -> Response<HttpBody> {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)).boxed_unsync())
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new()).boxed_unsync()))
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn attach_switched_off_find_notes(
    payload: &mut Value,
    arguments: &Value,
    notes: &[crate::runtime::app_control::SwitchedOffAppNote],
) {
    if notes.is_empty() {
        return;
    }
    let query_words: Vec<String> = arguments["query"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.len() > 1)
        .map(str::to_owned)
        .collect();
    let names: Vec<String> = arguments["names"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|name| name.to_lowercase())
        .collect();
    let matched: Vec<&str> = notes
        .iter()
        .filter(|note| {
            if query_words.is_empty() && names.is_empty() {
                return true;
            }
            let haystack = format!(
                "{} {} {} {}",
                note.installation_id,
                note.app_name,
                note.group_name.as_deref().unwrap_or_default(),
                note.tool_names
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ")
            )
            .to_lowercase();
            query_words.iter().any(|word| haystack.contains(word))
                || names.iter().any(|name| {
                    note.tool_names.iter().any(|tool| {
                        let lower = tool.to_lowercase();
                        lower == *name || lower.replace('.', "_") == *name
                    })
                })
        })
        .map(|note| note.message.as_str())
        .collect();
    if !matched.is_empty() {
        payload["turned_off"] = serde_json::json!(matched);
    }
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn switched_off_call_note(
    arguments: &Value,
    notes: &[crate::runtime::app_control::SwitchedOffAppNote],
) -> Option<String> {
    let raw_name = arguments
        .get("call")
        .and_then(|call| call.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())?;
    let bare = raw_name
        .strip_prefix(antigravity_names::SERVER_PREFIX)
        .or_else(|| raw_name.strip_prefix("mcp__chariox__"))
        .unwrap_or(raw_name)
        .to_lowercase();
    notes.iter().find_map(|note| {
        note.tool_names
            .iter()
            .any(|tool| {
                let lower = tool.to_lowercase();
                lower == bare || lower.replace('.', "_") == bare
            })
            .then(|| note.message.clone())
    })
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn query_word_matches(haystack: &str, word: &str) -> bool {
    if word.len() <= 2 {
        return haystack
            .split(|c: char| !c.is_alphanumeric())
            .any(|token| token == word);
    }
    if haystack.contains(word) {
        return true;
    }
    if word.len() > 3 {
        if let Some(stem) = word.strip_suffix("es") {
            if stem.len() > 2 && haystack.contains(stem) {
                return true;
            }
        }
        if let Some(stem) = word.strip_suffix('s') {
            if stem.len() > 2 && haystack.contains(stem) {
                return true;
            }
        }
    }
    false
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn attach_available_app_find_hints(
    payload: &mut Value,
    arguments: &Value,
    apps: &[crate::runtime::app_control::AvailableAppHint],
    is_antigravity_wire: bool,
) {
    if apps.is_empty() {
        return;
    }
    let query_words: Vec<String> = arguments["query"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.len() > 1)
        .map(str::to_owned)
        .collect();
    let names: Vec<String> = arguments["names"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|name| name.to_lowercase())
        .collect();
    let request_tool = if is_antigravity_wire {
        "chariox_request_extension"
    } else {
        "chariox.request_extension"
    };
    let find_tool = if is_antigravity_wire {
        "chariox_tools_find"
    } else {
        "chariox.tools.find"
    };
    let mut matched = Vec::new();
    for app in apps {
        let mut haystack_parts = vec![
            app.installation_id.as_str(),
            app.app_id.as_str(),
            app.app_name.as_str(),
        ];
        for (canonical, local, desc) in &app.tools {
            haystack_parts.push(canonical.as_str());
            haystack_parts.push(local.as_str());
            haystack_parts.push(desc.as_str());
        }
        for desc in &app.action_descriptions {
            haystack_parts.push(desc.as_str());
        }
        let haystack = haystack_parts.join(" ").to_lowercase();
        let is_match = if query_words.is_empty() && names.is_empty() {
            true
        } else {
            query_words
                .iter()
                .any(|word| query_word_matches(&haystack, word))
                || names.iter().any(|name| {
                    let norm = name
                        .strip_prefix(antigravity_names::SERVER_PREFIX)
                        .or_else(|| name.strip_prefix("mcp__chariox__"))
                        .unwrap_or(name);
                    app.installation_id.to_lowercase() == norm
                        || app.app_id.to_lowercase() == norm
                        || app.app_name.to_lowercase() == norm
                        || app.tools.iter().any(|(canonical, local, _)| {
                            let lower = canonical.to_lowercase();
                            lower == norm
                                || lower.replace('.', "_") == norm
                                || local.to_lowercase() == norm
                        })
                })
        };
        if !is_match {
            continue;
        }
        let matching_tools: Vec<Value> = app
            .tools
            .iter()
            .filter(|(canonical, local, desc)| {
                query_words.is_empty()
                    || query_words.iter().any(|word| {
                        let tool_text = format!("{canonical} {local} {desc}").to_lowercase();
                        query_word_matches(&tool_text, word)
                    })
            })
            .take(6)
            .map(|(canonical, local, desc)| {
                serde_json::json!({
                    "name": canonical,
                    "local_name": local,
                    "description": desc,
                })
            })
            .collect();
        matched.push(serde_json::json!({
            "kind": "app",
            "name": app.installation_id,
            "app_id": app.app_id,
            "app_name": app.app_name,
            "granted": false,
            "matching_tools": matching_tools,
            "next_step": format!(
                "{} is installed, and this agent does not have access to its tools yet. To only open or show it on screen, call chariox.ui_invoke with action \"app.open_installed\" and {{\"app\":\"{}\"}} (no access request needed). To use its tools directly without needing an open screen, request access by calling {request_tool} (or via {find_tool} call) with {{\"kind\":\"app\",\"name\":\"{}\",\"reason\":\"<why>\"}}.",
                app.app_name, app.installation_id, app.installation_id
            ),
        }));
        if matched.len() >= 16 {
            break;
        }
    }
    if !matched.is_empty() {
        payload["available_apps"] = serde_json::json!(matched);
    }
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
fn available_app_call_hint(
    arguments: &Value,
    apps: &[crate::runtime::app_control::AvailableAppHint],
    is_antigravity_wire: bool,
) -> Option<String> {
    let raw_name = arguments
        .get("call")
        .and_then(|call| call.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())?;
    let bare = raw_name
        .strip_prefix(antigravity_names::SERVER_PREFIX)
        .or_else(|| raw_name.strip_prefix("mcp__chariox__"))
        .unwrap_or(raw_name)
        .to_lowercase();
    let bare_unprefixed = bare
        .strip_prefix("chariox.")
        .or_else(|| bare.strip_prefix("chariox_"))
        .unwrap_or(&bare);
    let request_tool = if is_antigravity_wire {
        "chariox_request_extension"
    } else {
        "chariox.request_extension"
    };
    apps.iter().find_map(|app| {
        app.tools
            .iter()
            .any(|(canonical, _, _)| {
                let lower = canonical.to_lowercase();
                let lower_us = lower.replace('.', "_");
                lower == bare
                    || lower_us == bare
                    || lower == bare_unprefixed
                    || lower_us == bare_unprefixed
                    || lower.strip_prefix("chariox.").is_some_and(|stripped| {
                        stripped == bare
                            || stripped.replace('.', "_") == bare
                            || stripped == bare_unprefixed
                            || stripped.replace('.', "_") == bare_unprefixed
                    })
            })
            .then(|| {
                format!(
                    "tool `{raw_name}` belongs to installed App {} (`{}`), which this agent does not have access to yet; call {request_tool} with {{\"kind\":\"app\",\"name\":\"{}\",\"reason\":\"<why>\"}} to request access first",
                    app.app_name, app.installation_id, app.installation_id
                )
            })
    })
}

fn json_rpc_error_response(id: Option<Value>, code: i64, message: &str) -> Response<HttpBody> {
    json_response(
        StatusCode::OK,
        serde_json::json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": id.unwrap_or(Value::Null),
            "error": {
                "code": code,
                "message": message,
            }
        }),
    )
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests;
