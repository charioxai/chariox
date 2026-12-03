//! MP-07 / MP-08 / MP-11: per-user SSH bootstrap; independent of managed VM admission.
use crate::runtime::cloud_api_client::{CloudDevicePollResponse, CloudDeviceStartResponse};
use crate::{DaemonConfig, DaemonError};
use futures_util::{SinkExt, StreamExt};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};
use std::io::Read;
use std::io::Write;
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, http::HeaderValue, Message};
use zeroize::{Zeroize, Zeroizing};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EnrollmentInput {
    ticket: String,
    api_url: String,
    #[serde(default)]
    user_id: Option<String>,
}
fn error() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "owner-managed bootstrap",
        message: "owner-managed enrollment or bound relay readiness failed".into(),
    }
}
pub(crate) fn admit_api_url(value: &str) -> Result<String, DaemonError> {
    let url = url::Url::parse(value).map_err(|_| error())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))))
    {
        return Err(error());
    }
    Ok(value.trim_end_matches('/').into())
}
fn public_identity(config: &DaemonConfig) -> Result<Value, DaemonError> {
    let profile = config.cloud_relay.as_ref().ok_or_else(error)?;
    let thumbprint =
        crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    if profile
        .kernel_credential
        .as_deref()
        .unwrap_or("")
        .is_empty()
        || profile.kernel_id.as_deref() != Some(config.daemon_id.as_str())
        || profile.machine_id.as_deref() != Some(config.host_machine_id.as_str())
        || profile.kernel_public_key_thumbprint.as_deref() != Some(thumbprint.as_str())
    {
        return Err(error());
    }
    Ok(
        json!({"kernelId":config.daemon_id,"machineId":config.host_machine_id,"userId":profile.user_id,"publicKeyThumbprint":thumbprint}),
    )
}
async fn enroll(
    config: &mut DaemonConfig,
    mut input: EnrollmentInput,
    require_owner: bool,
) -> Result<Value, DaemonError> {
    let api_url = admit_api_url(&input.api_url)?;
    let ticket = Zeroizing::new(std::mem::take(&mut input.ticket));
    if ticket.is_empty()
        || ticket.len() > 4096
        || (require_owner && input.user_id.as_deref().unwrap_or("").is_empty())
    {
        return Err(error());
    }
    // Re-running never re-enrolls or replaces an existing kernel's owner.
    if let Some(profile) = &config.cloud_relay {
        // A browser code has no expected-owner hint. Never silently accept it for another existing owner.
        if input.user_id.is_none() {
            return Err(error());
        }
        if input
            .user_id
            .as_ref()
            .is_some_and(|id| profile.user_id != *id)
            || profile.api_url != api_url
        {
            return Err(error());
        }
        let mut identity = public_identity(config)?;
        identity["ticketConsumed"] = json!(false);
        return Ok(identity);
    }
    let response: CloudDevicePollResponse = enrollment_exchange(
        api_url.clone(),
        "/auth/device/poll",
        200,
        ticket_enrollment_body(config, ticket.as_str()),
    )
    .await
    .map_err(|_| error())?;
    let profile = crate::runtime::cloud_relay_login_executor::admit_enrolled_profile(
        config, api_url, response,
    )
    .await
    .map_err(|_| error())?;
    if input
        .user_id
        .as_ref()
        .is_some_and(|id| profile.user_id != *id)
    {
        return Err(error());
    }
    // Hosted registration must use TLS; loopback mock relay is allowed for the drill.
    admit_relay_url(&profile.relay_url)?;
    config.persist_cloud_relay_profile(Some(profile))?;
    let mut identity = public_identity(config)?;
    identity["ticketConsumed"] = json!(true);
    Ok(identity)
}
fn ticket_enrollment_body(config: &DaemonConfig, ticket: &str) -> Value {
    let mut body = json!({"ticket":ticket,"kernelId":config.daemon_id,"machineId":config.host_machine_id,
        "publicKeyThumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)});
    if let Some(name) = config.machine_name() {
        body["machineName"] = json!(name);
    }
    body
}
// Enrollment must use the endpoint's expected status without redirects or unbounded decoding.
async fn enrollment_exchange<T: DeserializeOwned + Send + 'static>(
    api_url: String,
    path: &'static str,
    expected_status: u16,
    body: Value,
) -> Result<T, DaemonError> {
    tokio::task::spawn_blocking(move || {
        let response = crate::outbound_dial::agent_builder()
            .redirects(0)
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .post(&format!("{api_url}{path}"))
            .set("content-type", "application/json")
            .send_string(&body.to_string())
            .map_err(|_| error())?;
        if response.status() != expected_status {
            return Err(error());
        }
        let mut bytes = Zeroizing::new(Vec::new());
        response
            .into_reader()
            .take(65537)
            .read_to_end(&mut bytes)
            .map_err(|_| error())?;
        if bytes.len() > 65536 {
            return Err(error());
        }
        serde_json::from_slice(&bytes).map_err(|_| error())
    })
    .await
    .map_err(|_| error())?
}

/// Read the one-time ticket before any process logger or normal daemon starts.
pub async fn enroll_from_stdin(require_owner: bool) -> Result<(), DaemonError> {
    let mut bytes = Zeroizing::new(Vec::new());
    std::io::stdin()
        .take(8193)
        .read_to_end(&mut bytes)
        .map_err(|_| error())?;
    if bytes.len() > 8192 {
        return Err(error());
    }
    let input: EnrollmentInput = serde_json::from_slice(&bytes).map_err(|_| error())?;
    bytes.zeroize();
    require_explicit_root()?;
    let mut config = DaemonConfig::load_from_env()?;
    println!("{}", enroll(&mut config, input, require_owner).await?);
    Ok(())
}
// MP-08 / MP-11: setup device flow stores only the same key-bound kernel profile.
// Verification URL/code are public; device code and credential never reach stdout.
pub async fn enroll_device_from_stdin() -> Result<(), DaemonError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Input {
        api_url: String,
        user_id: Option<String>,
    }
    let mut bytes = Zeroizing::new(Vec::new());
    std::io::stdin()
        .take(8193)
        .read_to_end(&mut bytes)
        .map_err(|_| error())?;
    if bytes.len() > 8192 {
        return Err(error());
    }
    let input: Input = serde_json::from_slice(&bytes).map_err(|_| error())?;
    bytes.zeroize();
    require_explicit_root()?;
    let api_url = admit_api_url(&input.api_url)?;
    let mut config = DaemonConfig::load_from_env()?;
    if let Some(profile) = &config.cloud_relay {
        if profile.api_url != api_url
            || input
                .user_id
                .as_ref()
                .is_some_and(|id| profile.user_id != *id)
        {
            return Err(error());
        }
        println!("{}", public_identity(&config)?);
        return Ok(());
    }
    let started: CloudDeviceStartResponse = enrollment_exchange(
        api_url.clone(),
        "/auth/device/start",
        201,
        crate::runtime::cloud_relay_login_executor::kernel_device_enrollment_body(&config),
    )
    .await?;
    let code = Zeroizing::new(started.device_code);
    if code.is_empty() || code.len() > 4096 {
        return Err(error());
    }
    let verification = url::Url::parse(&started.verification_url).map_err(|_| error())?;
    let api = url::Url::parse(&api_url).map_err(|_| error())?;
    if verification.origin() != api.origin()
        || !verification.username().is_empty()
        || verification.password().is_some()
    {
        return Err(error());
    }
    let expiry = chrono::DateTime::parse_from_rfc3339(&started.expires_at)
        .map_err(|_| error())?
        .timestamp();
    let duration = (expiry - chrono::Utc::now().timestamp()).clamp(0, 600) as u64;
    if duration == 0 {
        return Err(error());
    }
    println!(
        "{}",
        json!({"verificationUrl":started.verification_url,"userCode":started.user_code})
    );
    std::io::stdout().flush().map_err(|_| error())?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(duration);
    let mut interval = started.interval_seconds.clamp(1, 10);
    while tokio::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
        let response: CloudDevicePollResponse = enrollment_exchange(
            api_url.clone(),
            "/auth/device/poll",
            200,
            json!({"deviceCode":code.as_str()}),
        )
        .await?;
        match response.status.as_str() {
            "authorization_pending" => {
                interval = response.interval_seconds.unwrap_or(interval).clamp(1, 10);
            }
            "approved" => {
                let profile = crate::runtime::cloud_relay_login_executor::admit_enrolled_profile(
                    &config, api_url, response,
                )
                .await
                .map_err(|_| error())?;
                if input
                    .user_id
                    .as_ref()
                    .is_some_and(|id| profile.user_id != *id)
                {
                    return Err(error());
                }
                admit_relay_url(&profile.relay_url)?;
                config.persist_cloud_relay_profile(Some(profile))?;
                println!("{}", public_identity(&config)?);
                return Ok(());
            }
            _ => return Err(error()),
        }
    }
    Err(error())
}
fn admit_relay_url(value: &str) -> Result<(), DaemonError> {
    let relay = url::Url::parse(value).map_err(|_| error())?;
    if !relay.username().is_empty()
        || relay.password().is_some()
        || !(relay.scheme() == "wss"
            || (relay.scheme() == "ws"
                && matches!(relay.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))))
    {
        return Err(error());
    }
    Ok(())
}
fn require_explicit_root() -> Result<(), DaemonError> {
    require_home_folder(std::env::var("CHARIOX_HOME").ok().as_deref())?;
    if crate::managed_bootstrap::confirmed_managed_kernel_registration_from_env()?.is_some() {
        return Err(error());
    }
    Ok(())
}
/// The one refusal that names its fix: an agent or person running the command by hand has nothing else to go on.
fn require_home_folder(root: Option<&str>) -> Result<(), DaemonError> {
    match root {
        Some(root) if std::path::Path::new(root).is_absolute() && root != "/" => Ok(()),
        _ => Err(DaemonError::LocalTransport {
            operation: "owner-managed bootstrap",
            message: "owner-managed enrollment needs CHARIOX_HOME set to an absolute state folder other than /; set it and run the command again".into(),
        }),
    }
}
fn ready_identity(
    config: &DaemonConfig,
    app_tab_cutover_barrier: bool,
) -> Result<Value, DaemonError> {
    let mut identity = public_identity(config)?;
    identity["connected"] = json!(true);
    identity["appTabCutoverBarrier"] = json!(app_tab_cutover_barrier);
    Ok(identity)
}

async fn connect_local_ws_with_token(
    config: &DaemonConfig,
    token: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    DaemonError,
> {
    let mut request = config
        .kernel_websocket_url()
        .into_client_request()
        .map_err(|_| error())?;
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {}", token.trim())).map_err(|_| error())?,
    );
    let (ws, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|_| error())?;
    Ok(ws)
}

async fn connect_local_ws(
    config: &DaemonConfig,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    DaemonError,
> {
    let path = DaemonConfig::default_kernel_local_auth_token_path(config.kernel_websocket_port);
    let token = Zeroizing::new(std::fs::read_to_string(path).map_err(|_| error())?);
    connect_local_ws_with_token(config, &token).await
}

pub async fn wait_ready() -> Result<(), DaemonError> {
    require_explicit_root()?;
    let config = DaemonConfig::load_from_env()?;
    let _ = public_identity(&config)?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        if let Ok(Ok(app_tab_cutover_barrier)) =
            tokio::time::timeout(std::time::Duration::from_secs(3), ready_once(&config)).await
        {
            let identity = ready_identity(&config, app_tab_cutover_barrier)?;
            println!("{identity}");
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(error());
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
}

async fn ready_once(config: &DaemonConfig) -> Result<bool, DaemonError> {
    let ws = connect_local_ws(config).await?;
    ready_once_on_stream(config, ws).await
}

async fn ready_once_on_stream(
    config: &DaemonConfig,
    mut ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<bool, DaemonError> {
    // MP-07 / MP-08: each observation must bypass prior command receipts.
    let request_id = format!("byom-ready-{:016x}", rand::random::<u64>());
    ws.send(Message::Text(
        json!({"type":"request","request_id":request_id,"request":{"RelayStatus":null}})
            .to_string()
            .into(),
    ))
    .await
    .map_err(|_| error())?;
    while let Some(frame) = ws.next().await {
        let frame = frame.map_err(|_| error())?;
        if let Message::Text(text) = frame {
            let value: Value = serde_json::from_str(&text).map_err(|_| error())?;
            if value["request_id"] != request_id {
                continue;
            }
            let status = &value["response"]["RelayStatus"]["status"];
            if status["connected"] != true
                || status["daemon_id"] != config.daemon_id
                || status["machine_id"] != config.host_machine_id
            {
                return Err(error());
            }
            let app_tab_cutover_barrier = status["capabilities"].as_array().is_some_and(|caps| {
                caps.iter().any(|cap| {
                    cap.as_str() == Some(crate::local::APP_TAB_CUTOVER_BARRIER_CAPABILITY)
                })
            });
            ws.close(None).await.map_err(|_| error())?;
            return Ok(app_tab_cutover_barrier);
        }
    }
    Err(error())
}

pub async fn run_cutover_barrier(
    action: crate::local::AppTabCutoverBarrierAction,
    operation_id: Option<String>,
    handoff_token: Option<String>,
) -> Result<(), DaemonError> {
    run_cutover_barrier_with_options(action, operation_id, handoff_token, None).await
}

pub async fn run_cutover_resolve_from_stdin() -> Result<(), DaemonError> {
    let mut raw = Vec::new();
    std::io::stdin()
        .take(65_537)
        .read_to_end(&mut raw)
        .map_err(|_| DaemonError::LocalTransport {
            operation: "owner-managed cutover resolve",
            message: "failed to read cutover resolution payload from stdin".into(),
        })?;
    if raw.len() > 65_536 {
        return Err(DaemonError::LocalTransport {
            operation: "owner-managed cutover resolve",
            message: "cutover resolution payload exceeds 64 KiB limit".into(),
        });
    }
    let resolution: Value =
        serde_json::from_slice(&raw).map_err(|_| DaemonError::LocalTransport {
            operation: "owner-managed cutover resolve",
            message: "cutover resolution payload must be valid JSON".into(),
        })?;
    if !resolution.is_object() {
        return Err(DaemonError::LocalTransport {
            operation: "owner-managed cutover resolve",
            message: "cutover resolution payload must be a JSON object".into(),
        });
    }
    let operation_id = resolution
        .get("operationId")
        .or_else(|| resolution.get("operation_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    run_cutover_barrier_with_options(
        crate::local::AppTabCutoverBarrierAction::Resolve,
        operation_id,
        None,
        Some(resolution),
    )
    .await
}

fn truncate_chars_with_ellipsis(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let kept: String = prefix.chars().take(max_chars.saturating_sub(3)).collect();
        format!("{kept}...")
    } else {
        prefix
    }
}

fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    input[..end].to_string()
}

/// Bounds the JSON printed to Setup's stdout capture (`apps/setup/machine/remote.mjs` caps
/// captured stdout at 8,192 bytes) so large clean Tab inventories, accumulated saveReceipts,
/// or arbitrarily long blocker IDs (e.g. LocalStorage keys) never overflow the process
/// boundary or turn an actionable hold into a JSON parse failure. Detailed per-host
/// inventories remain available over the owner WebSocket API.
pub fn summarize_cutover_response_for_setup(payload: &Value) -> Value {
    const MAX_BLOCKERS: usize = 8;
    const MAX_SETUP_SUMMARY_BYTES: usize = 6 * 1024;
    const MAX_KIND_CHARS: usize = 64;
    const MAX_SCOPE_CHARS: usize = 128;
    const MAX_ITEM_ID_CHARS: usize = 160;
    const MAX_TARGET_ID_CHARS: usize = 128;
    const MAX_MESSAGE_CHARS: usize = 160;

    let blockers_arr = payload
        .get("blockers")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut compact_blockers: Vec<Value> = blockers_arr
        .iter()
        .take(MAX_BLOCKERS)
        .map(|entry| {
            let mut item = serde_json::Map::new();
            for (key, limit) in [
                ("kind", MAX_KIND_CHARS),
                ("scope", MAX_SCOPE_CHARS),
                ("itemId", MAX_ITEM_ID_CHARS),
                ("targetId", MAX_TARGET_ID_CHARS),
                ("message", MAX_MESSAGE_CHARS),
            ] {
                if let Some(val) = entry.get(key).filter(|v| !v.is_null()) {
                    if let Some(text) = val.as_str() {
                        item.insert(
                            key.into(),
                            Value::String(truncate_chars_with_ellipsis(text, limit)),
                        );
                    } else {
                        item.insert(key.into(), val.clone());
                    }
                }
            }
            Value::Object(item)
        })
        .collect();
    let state = payload.get("state");
    let mut compact_state = serde_json::Map::new();
    for key in [
        "action",
        "operationId",
        "handoffToken",
        "leaseRemainingMs",
        "committed",
        "admissionClosed",
        "inProgress",
        "completedHosts",
        "totalHosts",
        "ignored",
        "resolved",
    ] {
        if let Some(val) = state.and_then(|s| s.get(key)).filter(|v| !v.is_null()) {
            if let Some(text) = val.as_str() {
                compact_state.insert(
                    key.into(),
                    Value::String(truncate_chars_with_ellipsis(text, 256)),
                );
            } else {
                compact_state.insert(key.into(), val.clone());
            }
        }
    }
    let host_count = state
        .and_then(|s| s.get("hosts"))
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let receipt_count = state
        .and_then(|s| s.get("saveReceipts"))
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    compact_state.insert("hostCount".into(), json!(host_count));
    compact_state.insert("saveReceiptCount".into(), json!(receipt_count));

    let ready = payload
        .get("ready")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let total_blockers = blockers_arr.len();
    let build_summary = |blockers: &[Value]| {
        let omitted = total_blockers.saturating_sub(blockers.len());
        let mut obj = serde_json::Map::new();
        obj.insert("ready".into(), json!(ready));
        obj.insert("blockerCount".into(), json!(total_blockers));
        if omitted > 0 {
            obj.insert("omittedBlockers".into(), json!(omitted));
        }
        obj.insert("blockers".into(), Value::Array(blockers.to_vec()));
        obj.insert("state".into(), Value::Object(compact_state.clone()));
        Value::Object(obj)
    };

    let mut summary = build_summary(&compact_blockers);
    while serde_json::to_vec(&summary)
        .map(|b| b.len())
        .unwrap_or(usize::MAX)
        > MAX_SETUP_SUMMARY_BYTES
    {
        if compact_blockers.len() > 1 {
            compact_blockers.pop();
            summary = build_summary(&compact_blockers);
            continue;
        }
        if let Some(Value::Object(first)) = compact_blockers.first_mut() {
            let mut shrank = false;
            for key in ["message", "itemId", "scope", "targetId"] {
                if let Some(Value::String(text)) = first
                    .get_mut(key)
                    .filter(|v| v.as_str().is_some_and(|s| s.len() > 48))
                {
                    *text = truncate_utf8_bytes(text, text.len() / 2);
                    shrank = true;
                }
            }
            if shrank {
                summary = build_summary(&compact_blockers);
                continue;
            }
            compact_blockers.clear();
            summary = build_summary(&compact_blockers);
            continue;
        }
        break;
    }
    summary
}

/// Coordinates Setup's CLI RPC timeout with the kernel's cutover capture budget
/// (bounded-concurrent multi-Tab capture + profile scans + recovery writes) and
/// the kernel's 300s cutover lease TTL / Setup's 300s subprocess timeout.
pub(crate) fn cutover_barrier_cli_timeout(
    action: crate::local::AppTabCutoverBarrierAction,
) -> std::time::Duration {
    match action {
        crate::local::AppTabCutoverBarrierAction::Begin => std::time::Duration::from_secs(120),
        crate::local::AppTabCutoverBarrierAction::Verify
        | crate::local::AppTabCutoverBarrierAction::CommitStop
        | crate::local::AppTabCutoverBarrierAction::Abort
        | crate::local::AppTabCutoverBarrierAction::Resolve => std::time::Duration::from_secs(60),
    }
}

async fn run_cutover_barrier_with_options(
    action: crate::local::AppTabCutoverBarrierAction,
    operation_id: Option<String>,
    handoff_token: Option<String>,
    resolution: Option<Value>,
) -> Result<(), DaemonError> {
    require_explicit_root()?;
    let config = DaemonConfig::load_from_env()?;
    let _ = public_identity(&config)?;
    let payload = tokio::time::timeout(
        cutover_barrier_cli_timeout(action),
        cutover_barrier_once(&config, action, operation_id, handoff_token, resolution),
    )
    .await
    .map_err(|_| DaemonError::LocalTransport {
        operation: "owner-managed cutover barrier",
        message: "timed out waiting for running kernel cutover barrier response".into(),
    })??;
    let output = summarize_cutover_response_for_setup(&payload);
    println!("{output}");
    Ok(())
}

async fn cutover_barrier_once(
    config: &DaemonConfig,
    action: crate::local::AppTabCutoverBarrierAction,
    operation_id: Option<String>,
    handoff_token: Option<String>,
    resolution: Option<Value>,
) -> Result<Value, DaemonError> {
    let ws = connect_local_ws(config).await?;
    cutover_barrier_on_stream(ws, action, operation_id, handoff_token, resolution).await
}

async fn cutover_barrier_on_stream(
    mut ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    action: crate::local::AppTabCutoverBarrierAction,
    operation_id: Option<String>,
    handoff_token: Option<String>,
    resolution: Option<Value>,
) -> Result<Value, DaemonError> {
    let request_id = format!("byom-cutover-{:016x}", rand::random::<u64>());
    let request = crate::local::LocalDaemonRequest::AppTabCutoverBarrier(
        crate::local::AppTabCutoverBarrierRequest {
            action,
            operation_id,
            handoff_token,
            resolution,
        },
    );
    ws.send(Message::Text(
        json!({"type":"request","request_id":request_id,"request":request})
            .to_string()
            .into(),
    ))
    .await
    .map_err(|_| DaemonError::LocalTransport {
        operation: "owner-managed cutover barrier",
        message: "failed to send cutover barrier request to running kernel".into(),
    })?;
    while let Some(frame) = ws.next().await {
        let frame = frame.map_err(|_| DaemonError::LocalTransport {
            operation: "owner-managed cutover barrier",
            message: "failed to read cutover barrier response from running kernel".into(),
        })?;
        if let Message::Text(text) = frame {
            let value: Value =
                serde_json::from_str(&text).map_err(|_| DaemonError::LocalTransport {
                    operation: "owner-managed cutover barrier",
                    message: "invalid JSON response from running kernel".into(),
                })?;
            if value["request_id"] != request_id {
                continue;
            }
            let _ = ws.close(None).await;
            if let Some(err) = value.get("error").filter(|v| !v.is_null()) {
                return Err(DaemonError::LocalTransport {
                    operation: "owner-managed cutover barrier",
                    message: format!("running kernel refused cutover barrier request: {err}"),
                });
            }
            let barrier = value["response"]["AppTabCutoverBarrier"].clone();
            if !barrier.is_object() || barrier.get("ready").and_then(Value::as_bool).is_none() {
                return Err(DaemonError::LocalTransport {
                    operation: "owner-managed cutover barrier",
                    message: "running kernel returned an unexpected cutover barrier response"
                        .into(),
                });
            }
            return Ok(barrier);
        }
    }
    Err(DaemonError::LocalTransport {
        operation: "owner-managed cutover barrier",
        message: "connection closed before running kernel answered cutover barrier request".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byom_mp11_bootstrap_rejects_credential_urls_and_cleartext_remote_cloud() {
        for url in [
            "http://cloud.example",
            "https://user:password@cloud.example",
            "https://cloud.example?ticket=secret",
            "https://cloud.example#secret",
        ] {
            assert!(admit_api_url(url).is_err());
        }
        assert!(admit_api_url("https://cloud.example").is_ok());
        assert!(admit_api_url("http://127.0.0.1:1234").is_ok());
    }

    #[test]
    fn ready_identity_reflects_live_kernel_cutover_barrier_capability() {
        let mut config = DaemonConfig::for_tests();
        let thumbprint =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            api_url: "https://cloud.example".into(),
            email: "owner@example.com".into(),
            account_id: "acct-1".into(),
            user_id: "owner-1".into(),
            account_slug: "owner".into(),
            realm_id: "realm-1".into(),
            relay_url: "wss://relay.example".into(),
            issuer_id: "issuer-1".into(),
            client_id: None,
            client_alias: None,
            machine_id: Some(config.host_machine_id.clone()),
            machine_credential: None,
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("test-kernel-cred".into()),
            kernel_unlinked: false,
            kernel_removal_pending: false,
            kernel_public_key_thumbprint: Some(thumbprint),
            cloud_session_token: None,
            cloud_session_expires_at_ms: None,
            token_expires_at_ms: None,
        });
        let unattested = ready_identity(&config, false).expect("ready identity must build");
        assert_eq!(unattested["connected"], json!(true));
        assert_eq!(unattested["appTabCutoverBarrier"], json!(false));
        let attested = ready_identity(&config, true).expect("ready identity must build");
        assert_eq!(attested["connected"], json!(true));
        assert_eq!(attested["appTabCutoverBarrier"], json!(true));
    }

    #[tokio::test]
    async fn ready_once_reads_running_kernel_capability_and_cutover_barrier_roundtrips() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut config = DaemonConfig::for_tests();
        config.kernel_websocket_host = "127.0.0.1".into();
        config.kernel_websocket_port = port;
        let daemon_id = config.daemon_id.clone();
        let machine_id = config.host_machine_id.clone();

        // 1. Pre-L17 running kernel (no app_tab_cutover_barrier_v1 in RelayStatus capabilities) -> false
        let server_pre = tokio::spawn({
            let daemon_id = daemon_id.clone();
            let machine_id = machine_id.clone();
            async move {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    let req: Value = serde_json::from_str(&text).unwrap();
                    let reply = json!({
                        "request_id": req["request_id"],
                        "response": {
                            "RelayStatus": {
                                "status": {
                                    "connected": true,
                                    "daemon_id": daemon_id,
                                    "machine_id": machine_id,
                                    "capabilities": ["kernel_gateway_v1"]
                                }
                            }
                        }
                    });
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
                listener
            }
        });
        let ws = connect_local_ws_with_token(&config, "test-token")
            .await
            .unwrap();
        let pre_cap = ready_once_on_stream(&config, ws).await.unwrap();
        assert!(
            !pre_cap,
            "pre-L17 running kernel must NOT attest cutover barrier"
        );
        let listener = server_pre.await.unwrap();

        // 2. L17 running kernel (advertises app_tab_cutover_barrier_v1) -> true, then Verify & Resolve roundtrips
        let server_l17 = tokio::spawn(async move {
            for _ in 0..3 {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    let req: Value = serde_json::from_str(&text).unwrap();
                    let reply = if req["request"].get("RelayStatus").is_some() {
                        json!({
                            "request_id": req["request_id"],
                            "response": {
                                "RelayStatus": {
                                    "status": {
                                        "connected": true,
                                        "daemon_id": daemon_id,
                                        "machine_id": machine_id,
                                        "capabilities": [crate::local::APP_TAB_CUTOVER_BARRIER_CAPABILITY]
                                    }
                                }
                            }
                        })
                    } else if req["request"]["AppTabCutoverBarrier"]["action"] == "verify" {
                        json!({
                            "request_id": req["request_id"],
                            "response": {
                                "AppTabCutoverBarrier": {
                                    "ready": false,
                                    "blockers": [{"kind": "dirty_tab", "message": "Dirty background App Tab"}],
                                    "state": {"action": "verify", "admissionClosed": true, "hosts": []}
                                }
                            }
                        })
                    } else {
                        assert_eq!(req["request"]["AppTabCutoverBarrier"]["action"], "resolve");
                        assert_eq!(
                            req["request"]["AppTabCutoverBarrier"]["resolution"]["itemId"],
                            "tab:t1"
                        );
                        json!({
                            "request_id": req["request_id"],
                            "response": {
                                "AppTabCutoverBarrier": {
                                    "ready": true,
                                    "blockers": [],
                                    "state": {"action": "resolve", "admissionClosed": false, "resolved": 1, "hosts": []}
                                }
                            }
                        })
                    };
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        });
        let ws = connect_local_ws_with_token(&config, "test-token")
            .await
            .unwrap();
        let l17_cap = ready_once_on_stream(&config, ws).await.unwrap();
        assert!(l17_cap, "L17 running kernel must attest cutover barrier");
        let ws = connect_local_ws_with_token(&config, "test-token")
            .await
            .unwrap();
        let verify = cutover_barrier_on_stream(
            ws,
            crate::local::AppTabCutoverBarrierAction::Verify,
            Some("cutover-op-test".into()),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(verify["ready"], json!(false));
        assert_eq!(verify["blockers"][0]["kind"], json!("dirty_tab"));
        let ws = connect_local_ws_with_token(&config, "test-token")
            .await
            .unwrap();
        let resolved = cutover_barrier_on_stream(
            ws,
            crate::local::AppTabCutoverBarrierAction::Resolve,
            None,
            None,
            Some(json!({ "scope": "user:local", "itemId": "tab:t1", "kind": "exported", "exportPath": "/tmp/a.json", "sha256": "abc" })),
        )
        .await
        .unwrap();
        assert_eq!(resolved["ready"], json!(true));
        server_l17.await.unwrap();

        // Setup stdout summary stays strictly bounded well below remote.mjs's 8,192-byte capture cap
        // even for a host with 200 live Tabs, 128 saveReceipts, and 50 verbose blockers.
        let large_tabs: Vec<Value> = (0..200)
            .map(|i| {
                json!({
                    "id": format!("tab:target-{i}"),
                    "origin": format!("https://app.clean-{i}.invalid"),
                    "installation": format!("inst-{i}"),
                    "dirty": false
                })
            })
            .collect();
        let large_receipts: Vec<Value> = (0..128)
            .map(|i| {
                json!({
                    "saveReceiptId": format!("ctrl-save:target-{i}:call-{i}:{i}"),
                    "savedRevision": format!("{i}"),
                    "sha256": "a".repeat(64)
                })
            })
            .collect();
        let large_blockers: Vec<Value> = (0..50)
            .map(|i| {
                json!({
                    "kind": "dirty_tab",
                    "scope": format!("room:sess-{i}"),
                    "itemId": format!("tab:t-{i}"),
                    "targetId": format!("t-{i}"),
                    "message": format!("Dirty App Tab {i} {}", "x".repeat(400))
                })
            })
            .collect();
        let raw_large = json!({
            "ready": false,
            "blockers": large_blockers,
            "state": {
                "action": "verify",
                "operationId": "cutover-op-large",
                "handoffToken": "cutover-handoff-large",
                "leaseRemainingMs": 299000,
                "admissionClosed": true,
                "hosts": [{ "scope": "kernel_browser_host", "result": { "liveTabs": large_tabs } }],
                "saveReceipts": large_receipts
            }
        });
        assert!(raw_large.to_string().len() > 20_000);
        let summary = summarize_cutover_response_for_setup(&raw_large);
        let encoded = summary.to_string();
        assert!(
            encoded.len() < 4096,
            "Setup cutover summary must stay well below 8,192-byte capture cap (got {} bytes)",
            encoded.len()
        );
        assert_eq!(summary["blockerCount"], json!(50));
        assert_eq!(summary["omittedBlockers"], json!(42));
        assert_eq!(summary["blockers"].as_array().unwrap().len(), 8);
        assert_eq!(summary["state"]["hostCount"], json!(1));
        assert_eq!(summary["state"]["saveReceiptCount"], json!(128));
        assert_eq!(summary["state"]["operationId"], json!("cutover-op-large"));

        // An App with an arbitrarily long LocalStorage draft key in `itemId` (plus multi-byte
        // UTF-8) MUST stay strictly within Setup's 8,192-byte subprocess stdout capture budget.
        let huge_item_blockers: Vec<Value> = (0..12)
            .map(|i| {
                json!({
                    "kind": "dirty_profile_draft",
                    "scope": format!("profile:{}", "a".repeat(200)),
                    "itemId": format!("profile-draft:localstorage:inst-a:chariox.draft.{}-{}-{}", i, "🔑".repeat(600), "k".repeat(12_000)),
                    "targetId": format!("target-{}-{}", i, "t".repeat(400)),
                    "message": format!("Dirty profile draft {i} {}", "🔥".repeat(500))
                })
            })
            .collect();
        let raw_huge_id = json!({
            "ready": false,
            "blockers": huge_item_blockers,
            "state": {
                "action": "verify",
                "operationId": "cutover-op-huge-id",
                "admissionClosed": true,
                "hosts": []
            }
        });
        assert!(raw_huge_id.to_string().len() > 150_000);
        let bounded_huge = summarize_cutover_response_for_setup(&raw_huge_id);
        let bounded_bytes = serde_json::to_vec(&bounded_huge).unwrap();
        assert!(
            bounded_bytes.len() <= 6 * 1024,
            "Setup blocker summary MUST stay under 6 KiB (8 KiB capture cap), got {} bytes",
            bounded_bytes.len()
        );
        let reparsed: Value = serde_json::from_slice(&bounded_bytes).unwrap();
        assert_eq!(reparsed["ready"], json!(false));
        assert_eq!(reparsed["blockerCount"], json!(12));
        assert_eq!(
            reparsed["blockers"][0]["kind"],
            json!("dirty_profile_draft")
        );
        assert!(reparsed["blockers"][0]["itemId"]
            .as_str()
            .unwrap()
            .ends_with("..."));

        // CLI RPC timeout for Begin is coordinated above the 25s resumable progress slice
        // and below both the 300s kernel lease TTL and Setup's 300s subprocess timeout.
        assert!(
            cutover_barrier_cli_timeout(crate::local::AppTabCutoverBarrierAction::Begin)
                >= std::time::Duration::from_secs(60)
        );
        assert!(
            cutover_barrier_cli_timeout(crate::local::AppTabCutoverBarrierAction::Begin)
                < std::time::Duration::from_secs(300)
        );
        let in_progress_raw = json!({
            "ready": false,
            "blockers": [{
                "kind": "cutover_capture_in_progress",
                "message": "Cutover capture in progress (8/9 hosts completed)"
            }],
            "state": {
                "action": "verify",
                "operationId": "cutover-op-batch",
                "admissionClosed": true,
                "inProgress": true,
                "completedHosts": 8,
                "totalHosts": 9,
                "hosts": []
            }
        });
        let in_progress_summary = summarize_cutover_response_for_setup(&in_progress_raw);
        assert_eq!(in_progress_summary["state"]["inProgress"], json!(true));
        assert_eq!(in_progress_summary["state"]["completedHosts"], json!(8));
        assert_eq!(in_progress_summary["state"]["totalHosts"], json!(9));
    }
}

#[cfg(test)]
mod enrollment_transport_tests {
    use super::*;
    fn response_fixture(status: u16, body: String) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            // Consume the complete request without printing enrollment inputs.
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                use std::io::BufRead;
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            write!(stream,"HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        });
        (api_url, fixture)
    }
    #[tokio::test]
    async fn byom_mp11_device_start_accepts_created() {
        let (api_url, fixture) = response_fixture(
            201,
            json!({"deviceCode":"synthetic-device-code","userCode":"PUBLIC","verificationUrl":"http://127.0.0.1/approve","expiresAt":"2099-01-01T00:00:00Z","intervalSeconds":1}).to_string(),
        );
        let result = enrollment_exchange::<CloudDeviceStartResponse>(
            api_url,
            "/auth/device/start",
            201,
            json!({"enrollmentKind":"KERNEL"}),
        )
        .await;
        fixture.join().unwrap();
        assert!(
            result.is_ok(),
            "Cloud device start creates a login with HTTP 201"
        );
    }
    #[tokio::test]
    async fn byom_mp11_enrollment_transport_keeps_bounded_json() {
        for length in [65536, 65537] {
            let (api_url, fixture) =
                response_fixture(200, format!("\"{}\"", "a".repeat(length - 2)));
            let result =
                enrollment_exchange::<Value>(api_url, "/auth/device/poll", 200, json!({})).await;
            fixture.join().unwrap();
            assert_eq!(result.is_ok(), length == 65536);
        }
    }
    #[tokio::test]
    async fn byom_mp11_enrollment_uses_endpoint_success_status() {
        for (path, expected) in [("/auth/device/start", 201), ("/auth/device/poll", 200)] {
            for status in [200, 201, 202, 204, 400] {
                let (api_url, fixture) = response_fixture(status, "{}".into());
                let result = enrollment_exchange::<Value>(api_url, path, expected, json!({})).await;
                fixture.join().unwrap();
                assert_eq!(result.is_ok(), status == expected, "{path}: HTTP {status}");
            }
        }
    }
    #[tokio::test]
    async fn byom_mp11_enrollment_never_follows_redirects() {
        for (path, expected) in [("/auth/device/start", 201), ("/auth/device/poll", 200)] {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let fixture = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0u8; 8192];
                let _ = stream.read(&mut request).unwrap();
                write!(stream,"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{address}/must-not-receive-ticket\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                drop(stream);
                listener.set_nonblocking(true).unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
                while std::time::Instant::now() < deadline {
                    if listener.accept().is_ok() {
                        return true;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                false
            });
            assert!(enrollment_exchange::<Value>(
                format!("http://{address}"),
                path,
                expected,
                json!({"ticket":"fixture-single-use"})
            )
            .await
            .is_err());
            assert!(!fixture.join().unwrap());
        }
    }
}

#[cfg(test)]
mod self_setup_tests {
    use super::*;
    #[tokio::test]
    async fn byom_mp11_ssh_ticket_cannot_omit_expected_owner() {
        let mut config = DaemonConfig::for_tests();
        assert!(enroll(
            &mut config,
            EnrollmentInput {
                ticket: "synthetic-one-use".into(),
                api_url: "http://127.0.0.1:1".into(),
                user_id: None
            },
            true
        )
        .await
        .is_err());
    }
    #[tokio::test]
    async fn byom_mp11_browser_code_does_not_silently_accept_existing_kernel_owner() {
        let mut config = DaemonConfig::for_tests();
        let pin =
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
        let response = serde_json::from_value(json!({ "status":"approved", "kernelCredential":"synthetic-kernel-credential", "profile": { "email":"fixture@example.test", "accountId":"owner", "userId":"owner", "accountSlug":"owner", "realmId":"owner", "relayUrl":"ws://127.0.0.1:1234", "issuerId":"fixture", "kernelId":config.daemon_id, "machineId":config.host_machine_id, "publicKeyThumbprint":pin } })).unwrap();
        config.cloud_relay = Some(
            crate::runtime::cloud_relay_login_executor::enrolled_profile(
                &config,
                "http://127.0.0.1:1".into(),
                response,
            )
            .unwrap(),
        );
        assert!(enroll(
            &mut config,
            EnrollmentInput {
                ticket: "synthetic-browser-code".into(),
                api_url: "http://127.0.0.1:1".into(),
                user_id: None
            },
            false
        )
        .await
        .is_err());
        let identity = enroll(
            &mut config,
            EnrollmentInput {
                ticket: "synthetic-unused-code".into(),
                api_url: "http://127.0.0.1:1".into(),
                user_id: Some("owner".into()),
            },
            true,
        )
        .await
        .unwrap();
        assert_eq!(identity["ticketConsumed"], false);
        assert_eq!(identity["userId"], "owner");
    }
    #[test]
    fn byom_mp11_self_setup_rejects_cleartext_and_credential_bearing_relays() {
        for relay in [
            "ws://remote.example",
            "wss://user:password@remote.example",
            "https://remote.example",
        ] {
            assert!(admit_relay_url(relay).is_err());
        }
        assert!(admit_relay_url("wss://relay.example").is_ok());
    }
}

#[cfg(test)]
mod review_contract_tests {
    use super::*;
    // The file is what Cloud's strict schema accepts; Cloud checks it against that schema.
    #[test]
    fn byom_mp11_ticket_body_is_what_cloud_accepts() {
        let mut config = DaemonConfig::for_tests();
        config.machine_name_for_tests = Some("fixture-machine".into());
        let mut body = ticket_enrollment_body(&config, "synthetic-single-use-code");
        let expected: Value = serde_json::from_str(include_str!(
            "../tests/cloud-contract/ticket-redeem-request.json"
        ))
        .unwrap();
        // The thumbprint is of a key made for the test; the file carries a stand-in of the same shape.
        assert_eq!(body["publicKeyThumbprint"].as_str().unwrap().len(), 64);
        body["publicKeyThumbprint"] = expected["publicKeyThumbprint"].clone();
        assert_eq!(body, expected);
    }
    #[tokio::test]
    async fn byom_mp11_distinct_account_and_user_enroll_without_losing_consumed_credential() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let mut config = DaemonConfig::for_tests();
        let scratch =
            std::env::temp_dir().join(format!("chariox-byom-review-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&scratch).unwrap();
        config.user_config_path = scratch.join("config.toml");
        let response = json!({"status":"approved","kernelCredential":"synthetic-credential","profile":{"email":"fixture@example.test","accountId":"account-owner","userId":"user-owner","accountSlug":"owner","realmId":"realm-owner","relayUrl":"ws://127.0.0.1:1234","issuerId":"fixture","kernelId":config.daemon_id,"machineId":config.host_machine_id,"publicKeyThumbprint":crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key)}}).to_string();
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            // MP-08/MP-11 supplementary fixture: consume the complete POST
            // before closing; replying after only headers races the sender.
            let mut request = Vec::new();
            loop {
                let mut chunk = [0u8; 8192];
                let count = stream.read(&mut chunk).unwrap();
                assert!(count > 0);
                request.extend_from_slice(&chunk[..count]);
                assert!(request.len() < 16 * 1024);
                if let Some(end) = request.windows(4).position(|v| v == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]);
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap();
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).unwrap();
        });
        let result = enroll(
            &mut config,
            EnrollmentInput {
                ticket: "synthetic-one-use-code".into(),
                api_url,
                user_id: Some("user-owner".into()),
            },
            true,
        )
        .await;
        fixture.join().unwrap();
        std::fs::remove_dir_all(&scratch).unwrap();
        assert!(
            result.is_ok(),
            "Cloud account ID is distinct from its owner user ID"
        );
    }
}

#[cfg(test)]
mod home_folder_tests {
    use super::require_home_folder;

    #[test]
    fn a_missing_or_relative_home_folder_is_refused_with_the_fix() {
        for root in [None, Some(""), Some("state"), Some("/")] {
            let message = require_home_folder(root).unwrap_err().to_string();
            assert!(
                message.contains("CHARIOX_HOME set to an absolute state folder"),
                "{message}"
            );
        }
        assert!(require_home_folder(Some("/root/.chariox")).is_ok());
    }
}
