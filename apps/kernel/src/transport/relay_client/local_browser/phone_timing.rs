//! Development-only timing for the local phone UI. Only typed counters and
//! timings cross this boundary, never arbitrary browser diagnostics.
use super::*;

pub(super) const PATH: &str = "/local-ui/v1/phone-timing";

pub(super) fn instrument(mut html: Vec<u8>) -> Vec<u8> {
    html.extend_from_slice(
        concat!(
            "<script type=\"module\">",
            include_str!("phone_timing.js"),
            "</script>"
        )
        .as_bytes(),
    );
    html
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Report {
    Timing(Sample),
    Swipe(SwipeReport),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    origin_ms: u64,
    start_ms: u64,
    first_frame_ms: u64,
    frame_gaps_us: Vec<u32>,
    events: Vec<Event>,
    long_tasks: u32,
    layout_shifts: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SwipeReport {
    surface: SwipeSurface,
    outcome: SwipeOutcome,
    upward_px: i32,
    sideways_px: u32,
    duration_ms: u32,
    #[serde(default)]
    since_wake_ms: Option<u64>,
    #[serde(default)]
    since_connect_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    blank_source: Option<BlankSource>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum SwipeSurface {
    Lock,
    KeyboardHome,
    HomeEdge,
    StatusBar,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum BlankSource {
    Idle,
    Kernel,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum SwipeOutcome {
    Unlocked,
    PinStageOpened,
    HomeSent,
    QuickOpened,
    AboveEdge,
    Excluded,
    ArrivedGuard,
    Woke,
    Short,
    Sideways,
    Cancelled,
    NoStart,
    NoEnd,
    Busy,
    Submitting,
    Refused,
    ShellOnlyLock,
    HoldingScreen,
    NotCover,
    MultiTouch,
    ListScroll,
    BlankedAtEnd,
    NotAtBottom,
    NoHit,
    PointerIdMismatch,
    DxExceeded,
    KeyGestureTaken,
    TypedKey,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Event {
    kind: Input,
    start_ms: u64,
    duration_ms: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Input {
    PointerDown,
    PointerUp,
    KeyDown,
    Wheel,
}

pub(super) async fn report(state: &LocalUiState, req: Request<Incoming>) -> Response<Full<Bytes>> {
    if let Err(reason) = check_exact_origin(&req, state.port) {
        return plain_response(StatusCode::FORBIDDEN, reason);
    }
    if state.validate_session_cookie(&req).is_none() {
        return plain_response(StatusCode::FORBIDDEN, "missing or invalid local ui session");
    }
    let Ok(body) = Limited::new(req.into_body(), MAX_JSON_BODY_BYTES)
        .collect()
        .await
    else {
        return plain_response(StatusCode::BAD_REQUEST, "invalid timing body");
    };
    let Ok(report) = serde_json::from_slice::<Report>(&body.to_bytes()) else {
        return plain_response(StatusCode::BAD_REQUEST, "invalid timing sample");
    };
    match report {
        Report::Timing(sample) => crate::logging::info_with_fields(
            "daemon.phone_timing",
            "phone interaction timings",
            serde_json::json!(sample),
        ),
        Report::Swipe(swipe) => crate::logging::info_with_fields(
            "daemon.phone_timing",
            "phone swipe outcome",
            serde_json::json!(swipe),
        ),
    }
    plain_response(StatusCode::OK, "ok")
}
