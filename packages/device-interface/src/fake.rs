// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! A fake device pack: every v1 service with deterministic answers, so kernels and pack tooling can run the whole
//! interface without hardware. Tests drive it (an incoming call, a text, the proximity sensor, the screen) and read
//! back what the kernel asked for (audio routes, feedback, boosts, DTMF).

use crate::manifest::{Manifest, ServiceSource};
use crate::services::{audio, camera, display, lock, power, sensors, sms, telephony, Service};
use crate::{ErrorBody, Event, Hello, HELLO, PROTOCOL_VERSION};
use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

pub const FAKE_PACK: &str = "fake-pack";
pub const FAKE_PACK_VERSION: &str = "1.0.0";
/// Every fake preview and photo: a real 640x480 baseline JPEG of one colour (2 KB, `fixtures/fake-photo.jpg`, made with
/// `ffmpeg -f lavfi -i color=c=0x3060a0:size=640x480 -frames:v 1 -q:v 20 -flags +bitexact`).
pub const FAKE_JPEG: &[u8] = include_bytes!("../fixtures/fake-photo.jpg");
/// Every fake clip: a real one-second 640x480 H.264 MP4 of the same colour (1.6 KB), written at compile time by
/// `fake_clip` because the repository tracks no recordings.
pub const FAKE_MP4: &[u8] = crate::fake_clip::CLIP;
/// The size of both fixtures.
pub const FAKE_MEDIA_WIDTH: u32 = 640;
pub const FAKE_MEDIA_HEIGHT: u32 = 480;
/// How long the fake clip is, whatever length was asked for.
pub const FAKE_CLIP_DURATION_MS: u64 = 1000;

/// What the fake records and answers.
#[derive(Debug, Default)]
pub struct FakeState {
    pub calls: BTreeMap<String, telephony::Call>,
    pub next_call: u64,
    pub dtmf: Vec<(String, String)>,
    pub inbox: Vec<sms::Message>,
    pub sent: Vec<sms::SendParams>,
    pub next_sms: u64,
    /// The modem is not there or not ready yet.
    pub sms_missing: bool,
    pub call_audio: BTreeMap<String, audio::Handle>,
    pub routes: BTreeMap<String, audio::Route>,
    pub audio_log: Vec<String>,
    pub feedback: Vec<audio::FeedbackParams>,
    pub torch: bool,
    pub proximity_near: bool,
    pub battery_percent: u8,
    pub boosts: Vec<power::BoostParams>,
    pub backlight: u8,
    pub blanked: bool,
    pub wakes: u32,
    subscribers: BTreeMap<Service, Vec<Sender<Event>>>,
}

/// The fake pack. Clone it freely; clones share one state.
#[derive(Clone)]
pub struct FakePack {
    state: Arc<Mutex<FakeState>>,
    served: Vec<Service>,
    panel: display::Panel,
}

impl Default for FakePack {
    fn default() -> Self {
        Self::new()
    }
}

/// A fake pack listening on one socket per service.
pub struct RunningFakePack {
    pub pack: FakePack,
    pub manifest: Manifest,
    _servers: Vec<crate::server::Running>,
}

impl FakePack {
    /// Serves every v1 service.
    pub fn new() -> Self {
        Self::serving(&Service::ALL)
    }

    /// Serves only `services`; the others answer `unsupported` (and are left out of its manifest).
    pub fn serving(services: &[Service]) -> Self {
        let state = FakeState {
            battery_percent: 80,
            backlight: 50,
            ..FakeState::default()
        };
        Self {
            state: Arc::new(Mutex::new(state)),
            served: services.to_vec(),
            panel: fake_panel(),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, FakeState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The manifest of this pack with its sockets in `socket_dir` (`<service>.sock`).
    pub fn manifest(&self, socket_dir: &Path) -> Manifest {
        Manifest {
            pack: FAKE_PACK.into(),
            version: FAKE_PACK_VERSION.into(),
            protocol: PROTOCOL_VERSION,
            services: self
                .served
                .iter()
                .map(|service| {
                    (
                        *service,
                        ServiceSource::Socket(socket_path(socket_dir, *service)),
                    )
                })
                .collect(),
            data: BTreeMap::from([(
                Service::Display,
                json!({ "panel": serde_json::to_value(&self.panel).unwrap_or(Value::Null) }),
            )]),
        }
    }

    /// Listens on `<socket_dir>/<service>.sock` for each served service.
    pub fn listen(self, socket_dir: &Path) -> std::io::Result<RunningFakePack> {
        let handler: Arc<dyn crate::server::Handler> = Arc::new(self.clone());
        let mut servers = Vec::new();
        for service in &self.served {
            servers.push(crate::server::spawn(
                &socket_path(socket_dir, *service),
                handler.clone(),
            )?);
        }
        Ok(RunningFakePack {
            manifest: self.manifest(socket_dir),
            pack: self,
            _servers: servers,
        })
    }

    fn emit(&self, service: Service, event: &str, data: Value) {
        let mut state = self.state();
        if let Some(subscribers) = state.subscribers.get_mut(&service) {
            let event = Event::new(service, event, data);
            subscribers.retain(|subscriber| subscriber.send(event.clone()).is_ok());
        }
    }

    /// A call rings in on modem `0`; returns its id.
    pub fn ring_in(&self, number: &str) -> String {
        let id = {
            let mut state = self.state();
            state.next_call += 1;
            let id = state.next_call.to_string();
            state.calls.insert(
                id.clone(),
                telephony::Call {
                    id: id.clone(),
                    modem_id: "0".into(),
                    number: number.into(),
                    direction: telephony::Direction::Incoming,
                    state: telephony::CallState::RingingIn,
                    state_reason: None,
                    started_at_ms: None,
                },
            );
            id
        };
        self.emit(Service::Telephony, telephony::EVENT_CALLS, json!({}));
        id
    }

    /// A text arrives.
    pub fn receive_sms(&self, number: &str, text: &str) {
        let at = 1_700_000_000_001 + self.state().next_sms;
        self.receive_sms_at(number, text, at);
    }

    /// A text arrives with this time; 0 when the modem gives none.
    pub fn receive_sms_at(&self, number: &str, text: &str, timestamp_ms: u64) {
        let message = {
            let mut state = self.state();
            state.next_sms += 1;
            let message = sms::Message {
                handle: format!("in/{}", state.next_sms),
                number: number.into(),
                text: text.into(),
                timestamp_ms,
                received: true,
            };
            state.inbox.push(message.clone());
            message
        };
        self.emit(
            Service::Sms,
            sms::EVENT_RECEIVED,
            serde_json::to_value(message).unwrap_or(Value::Null),
        );
    }

    pub fn set_sms_capable(&self, capable: bool) {
        self.state().sms_missing = !capable;
        self.emit(Service::Sms, sms::EVENT_MODEM, Value::Null);
    }

    pub fn set_proximity(&self, near: bool) {
        self.state().proximity_near = near;
        self.emit(
            Service::Sensors,
            sensors::EVENT_PROXIMITY,
            json!(sensors::Proximity { near }),
        );
    }

    pub fn set_blanked(&self, blanked: bool) {
        self.state().blanked = blanked;
        self.emit(
            Service::Lock,
            lock::EVENT_SCREEN,
            json!(lock::Screen { blanked }),
        );
    }

    fn hello(&self, service: Service) -> Value {
        let mut capabilities: Vec<String> = crate::services::methods(service)
            .iter()
            .map(|method| method.to_string())
            .collect();
        if service == Service::Audio {
            capabilities.push(audio::CAP_FEEDBACK.into());
        }
        json!(Hello {
            protocol: PROTOCOL_VERSION,
            service: service.as_str().into(),
            pack: FAKE_PACK.into(),
            pack_version: FAKE_PACK_VERSION.into(),
            capabilities,
        })
    }

    fn telephony(&self, method: &str, params: &Value) -> Result<Value, ErrorBody> {
        match method {
            telephony::LIST_MODEMS => Ok(json!([telephony::Modem {
                id: "0".into(),
                manufacturer: Some("Chariox".into()),
                model: Some("Fake modem".into()),
                voice_capable: true,
                state: "registered".into(),
                own_numbers: vec!["+15550000000".into()],
            }])),
            telephony::LIST_CALLS => {
                let params: telephony::ModemParams = parse(params)?;
                let state = self.state();
                let calls: Vec<_> = state
                    .calls
                    .values()
                    .filter(|call| call.modem_id == params.modem_id)
                    .cloned()
                    .collect();
                Ok(json!(calls))
            }
            telephony::DIAL => {
                let params: telephony::DialParams = parse(params)?;
                let call = {
                    let mut state = self.state();
                    state.next_call += 1;
                    let call = telephony::Call {
                        id: state.next_call.to_string(),
                        modem_id: params.modem_id,
                        number: params.number,
                        direction: telephony::Direction::Outgoing,
                        state: telephony::CallState::Dialing,
                        state_reason: None,
                        started_at_ms: None,
                    };
                    state.calls.insert(call.id.clone(), call.clone());
                    call
                };
                self.emit(Service::Telephony, telephony::EVENT_CALLS, json!({}));
                Ok(json!(call))
            }
            telephony::ACCEPT => {
                let params: telephony::CallParams = parse(params)?;
                let call = {
                    let mut state = self.state();
                    let call = state.calls.get_mut(&params.call_id).ok_or_else(no_call)?;
                    call.state = telephony::CallState::Active;
                    call.started_at_ms = Some(1_700_000_000_000);
                    call.clone()
                };
                self.emit(Service::Telephony, telephony::EVENT_CALLS, json!({}));
                Ok(json!(call))
            }
            telephony::HANGUP => {
                let params: telephony::CallParams = parse(params)?;
                self.state()
                    .calls
                    .remove(&params.call_id)
                    .ok_or_else(no_call)?;
                self.emit(Service::Telephony, telephony::EVENT_CALLS, json!({}));
                Ok(Value::Null)
            }
            telephony::SEND_DTMF => {
                let params: telephony::DtmfParams = parse(params)?;
                let mut state = self.state();
                if !state.calls.contains_key(&params.call_id) {
                    return Err(no_call());
                }
                state.dtmf.push((params.call_id, params.tones));
                Ok(Value::Null)
            }
            _ => Err(unknown(Service::Telephony, method)),
        }
    }

    fn sms(&self, method: &str, params: &Value) -> Result<Value, ErrorBody> {
        match method {
            sms::STATUS => Ok(json!(sms::Status {
                sms_capable: !self.state().sms_missing,
                modem_name: Some("Fake modem".into()),
                reason: None,
            })),
            sms::LIST_RECEIVED => Ok(json!(self.state().inbox)),
            sms::SEND => {
                let params: sms::SendParams = parse(params)?;
                let mut state = self.state();
                state.next_sms += 1;
                let handle = format!("out/{}", state.next_sms);
                state.sent.push(params);
                Ok(json!(sms::Sent { handle }))
            }
            sms::DELETE => {
                let params: sms::DeleteParams = parse(params)?;
                let mut state = self.state();
                let before = state.inbox.len();
                state
                    .inbox
                    .retain(|message| message.handle != params.handle);
                if state.inbox.len() == before {
                    return Err(ErrorBody::new(
                        crate::codes::FAILED,
                        "No such message.",
                        false,
                    ));
                }
                Ok(Value::Null)
            }
            _ => Err(unknown(Service::Sms, method)),
        }
    }

    fn audio(&self, method: &str, params: &Value) -> Result<Value, ErrorBody> {
        let mut state = self.state();
        match method {
            audio::START_CALL_AUDIO => {
                let params: audio::StartParams = parse(params)?;
                if state.call_audio.contains_key(&params.call_id) {
                    return Err(ErrorBody::new(
                        crate::codes::BUSY,
                        "Call audio is already started for this call.",
                        false,
                    ));
                }
                let handle = audio::Handle {
                    call_id: params.call_id.clone(),
                    playback: format!("fake:playback/{}", params.call_id),
                    capture: format!("fake:capture/{}", params.call_id),
                    sample_rate_hz: 16_000,
                    channels: 1,
                    mode: audio::Mode::Call,
                    audio_use: params.audio_use,
                };
                state.audio_log.push(format!("start {}", params.call_id));
                state.call_audio.insert(params.call_id, handle.clone());
                Ok(json!(handle))
            }
            audio::STOP_CALL_AUDIO => {
                let params: audio::CallParams = parse(params)?;
                state.call_audio.remove(&params.call_id);
                state.routes.remove(&params.call_id);
                state.audio_log.push(format!("stop {}", params.call_id));
                Ok(Value::Null)
            }
            audio::SET_ROUTE => {
                let params: audio::SetRouteParams = parse(params)?;
                if !state.call_audio.contains_key(&params.call_id) {
                    return Err(no_call_audio());
                }
                state.routes.insert(
                    params.call_id,
                    audio::Route {
                        muted: params.muted,
                        speaker: params.speaker,
                    },
                );
                Ok(Value::Null)
            }
            audio::ROUTE => {
                let params: audio::CallParams = parse(params)?;
                Ok(json!(state.routes.get(&params.call_id)))
            }
            audio::HAND_TO_PERSON | audio::HAND_TO_KERNEL_VOICE => {
                let params: audio::CallParams = parse(params)?;
                let audio_use = if method == audio::HAND_TO_PERSON {
                    audio::AudioUse::Person
                } else {
                    audio::AudioUse::KernelVoice
                };
                let handle = state
                    .call_audio
                    .get_mut(&params.call_id)
                    .ok_or_else(no_call_audio)?;
                handle.audio_use = audio_use;
                state.audio_log.push(format!("{method} {}", params.call_id));
                Ok(Value::Null)
            }
            audio::FEEDBACK => {
                let params: audio::FeedbackParams = parse(params)?;
                state.feedback.push(params);
                Ok(Value::Null)
            }
            _ => Err(unknown(Service::Audio, method)),
        }
    }

    fn camera(&self, method: &str, params: &Value) -> Result<Value, ErrorBody> {
        match method {
            camera::LIST_CAMERAS => Ok(json!([camera::Camera {
                id: "fake-back".into(),
                label: "Fake back camera".into(),
                facing: camera::Facing::Back,
                resolutions: vec![camera::Resolution {
                    width: 640,
                    height: 480,
                }],
                has_flash: true,
                min_zoom_tenths: 10,
                max_zoom_tenths: 20,
                rotation_degrees: 0,
            }])),
            camera::SET_TORCH => {
                let params: camera::TorchParams = parse(params)?;
                self.state().torch = params.enabled;
                Ok(Value::Null)
            }
            camera::PREVIEW | camera::PHOTO | camera::VIDEO => {
                let params: camera::CaptureParams = parse(params)?;
                if params.camera_id != "fake-back" {
                    return Err(ErrorBody::new(
                        crate::codes::FAILED,
                        "No such camera.",
                        false,
                    ));
                }
                let video = method == camera::VIDEO;
                // The fixtures are what was "captured": their own size and length, not the ones asked for.
                Ok(json!(camera::Capture {
                    mime_type: if video { "video/mp4" } else { "image/jpeg" }.into(),
                    width: FAKE_MEDIA_WIDTH,
                    height: FAKE_MEDIA_HEIGHT,
                    duration_ms: video.then_some(FAKE_CLIP_DURATION_MS),
                    data_base64: base64::engine::general_purpose::STANDARD.encode(if video {
                        FAKE_MP4
                    } else {
                        FAKE_JPEG
                    }),
                }))
            }
            _ => Err(unknown(Service::Camera, method)),
        }
    }

    fn other(&self, service: Service, method: &str, params: &Value) -> Result<Value, ErrorBody> {
        let mut state = self.state();
        match (service, method) {
            (Service::Sensors, sensors::PROXIMITY) => Ok(json!(sensors::Proximity {
                near: state.proximity_near
            })),
            (Service::Power, power::BATTERY) => Ok(json!(power::Battery {
                present: true,
                percent: Some(state.battery_percent),
                charging: power::Charging::Discharging,
            })),
            (Service::Power, power::BOOST) => {
                let params: power::BoostParams = parse(params)?;
                state.boosts.push(params);
                Ok(Value::Null)
            }
            (Service::Display, display::PANEL) => Ok(json!(self.panel)),
            (Service::Display, display::BACKLIGHT) => Ok(json!(display::Backlight {
                percent: state.backlight
            })),
            (Service::Display, display::SET_BACKLIGHT) => {
                let params: display::Backlight = parse(params)?;
                if params.percent > 100 {
                    return Err(ErrorBody::new(
                        crate::codes::INVALID_REQUEST,
                        "Brightness is 0-100.",
                        false,
                    ));
                }
                state.backlight = params.percent;
                Ok(Value::Null)
            }
            (Service::Lock, lock::SCREEN) => Ok(json!(lock::Screen {
                blanked: state.blanked
            })),
            (Service::Lock, lock::WAKE) => {
                state.wakes += 1;
                state.blanked = false;
                Ok(Value::Null)
            }
            _ => Err(unknown(service, method)),
        }
    }
}

impl crate::server::Handler for FakePack {
    fn handle(&self, service: Service, method: &str, params: &Value) -> Result<Value, ErrorBody> {
        if !self.served.contains(&service) {
            return Err(ErrorBody::unsupported(format!(
                "The fake pack does not serve {service}."
            )));
        }
        if method == HELLO {
            return Ok(self.hello(service));
        }
        match service {
            Service::Telephony => self.telephony(method, params),
            Service::Sms => self.sms(method, params),
            Service::Audio => self.audio(method, params),
            Service::Camera => self.camera(method, params),
            _ => self.other(service, method, params),
        }
    }

    fn subscribe(&self, service: Service) -> Result<Receiver<Event>, ErrorBody> {
        if !matches!(
            service,
            Service::Telephony | Service::Sms | Service::Sensors | Service::Lock
        ) {
            return Err(ErrorBody::unsupported(format!(
                "The {service} service has no events."
            )));
        }
        let (tx, rx) = channel();
        self.state()
            .subscribers
            .entry(service)
            .or_default()
            .push(tx);
        Ok(rx)
    }
}

/// `<dir>/<service>.sock`.
pub fn socket_path(dir: &Path, service: Service) -> PathBuf {
    dir.join(format!("{}.sock", service.as_str()))
}

/// A made-up panel with a centred notch (not any real device).
pub fn fake_panel() -> display::Panel {
    display::Panel {
        width_px: 720,
        height_px: 1440,
        corner_radius_px: Some(24),
        cutouts: vec![display::Cutout {
            left_px: 260,
            right_px: 460,
            top_px: 0,
            bottom_px: Some(60),
        }],
    }
}

fn parse<T: DeserializeOwned>(params: &Value) -> Result<T, ErrorBody> {
    serde_json::from_value(params.clone())
        .map_err(|error| ErrorBody::new(crate::codes::INVALID_REQUEST, error.to_string(), false))
}

fn unknown(service: Service, method: &str) -> ErrorBody {
    ErrorBody::unsupported(format!("The {service} service has no `{method}`."))
}

fn no_call() -> ErrorBody {
    ErrorBody::new(crate::codes::FAILED, "No such call.", false)
}

fn no_call_audio() -> ErrorBody {
    ErrorBody::new(
        crate::codes::FAILED,
        "Call audio is not started for this call.",
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read_message, write_message, Request, Response};
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;

    fn ask(path: &Path, request: &Request) -> Response {
        let stream = UnixStream::connect(path).unwrap();
        let mut writer = stream.try_clone().unwrap();
        write_message(&mut writer, request).unwrap();
        read_message(&mut BufReader::new(stream)).unwrap().unwrap()
    }

    #[test]
    fn serves_hello_and_refuses_unknown_methods_and_versions() {
        let dir = std::env::temp_dir().join(format!("chariox-fake-pack-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let running = FakePack::serving(&[Service::Sensors]).listen(&dir).unwrap();
        let path = socket_path(&dir, Service::Sensors);
        let hello = ask(
            &path,
            &Request::new(1, Service::Sensors, HELLO, Value::Null),
        );
        let hello: Hello = serde_json::from_value(hello.result.unwrap()).unwrap();
        assert_eq!(hello.protocol, 1);
        assert_eq!(hello.capabilities, ["proximity"]);
        let reserved = ask(
            &path,
            &Request::new(2, Service::Sensors, "ambient_light", Value::Null),
        );
        assert_eq!(reserved.error.unwrap().code, "unsupported");
        let mut old = Request::new(3, Service::Sensors, HELLO, Value::Null);
        old.v = 2;
        assert_eq!(ask(&path, &old).error.unwrap().code, "version_mismatch");
        assert_eq!(running.manifest.services.len(), 1);
        drop(running);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Width and height from a JPEG's start-of-frame segment, when the bytes are a whole JPEG (SOI ... EOI).
    fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
        if !bytes.starts_with(&[0xFF, 0xD8]) || !bytes.ends_with(&[0xFF, 0xD9]) {
            return None;
        }
        let mut at = 2;
        while at + 9 < bytes.len() {
            if bytes[at] != 0xFF {
                return None;
            }
            let marker = bytes[at + 1];
            let length = usize::from(u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]));
            if matches!(marker, 0xC0..=0xC3) {
                let height = u16::from_be_bytes([bytes[at + 5], bytes[at + 6]]);
                let width = u16::from_be_bytes([bytes[at + 7], bytes[at + 8]]);
                return Some((u32::from(width), u32::from(height)));
            }
            at += 2 + length;
        }
        None
    }

    /// The top-level boxes of an MP4 file, which must cover it exactly.
    fn mp4_boxes(bytes: &[u8]) -> Vec<(String, &[u8])> {
        let mut boxes = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            assert!(
                size >= 8 && at + size <= bytes.len(),
                "box at {at} overruns the file"
            );
            let kind = String::from_utf8(bytes[at + 4..at + 8].to_vec()).unwrap();
            boxes.push((kind, &bytes[at + 8..at + size]));
            at += size;
        }
        boxes
    }

    #[test]
    fn the_fake_camera_answers_a_real_jpeg_and_a_real_mp4() {
        assert_eq!(
            jpeg_size(FAKE_JPEG),
            Some((FAKE_MEDIA_WIDTH, FAKE_MEDIA_HEIGHT))
        );

        let boxes = mp4_boxes(FAKE_MP4);
        let kinds: Vec<&str> = boxes.iter().map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(kinds.first(), Some(&"ftyp"));
        assert!(kinds.contains(&"mdat"));
        let moov = boxes.iter().find(|(kind, _)| kind == "moov").unwrap().1;
        // moov starts with its mvhd (version 0); after size, type, version/flags and two times come the timescale and
        // the duration.
        assert_eq!(&moov[4..8], b"mvhd");
        let field = |at: usize| u64::from(u32::from_be_bytes(moov[at..at + 4].try_into().unwrap()));
        assert_eq!(field(24) * 1000 / field(20), FAKE_CLIP_DURATION_MS);
        let avc = moov.windows(4).any(|window| window == b"avc1");
        assert!(avc, "the clip's track is H.264");

        let dir =
            std::env::temp_dir().join(format!("chariox-fake-pack-media-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let running = FakePack::serving(&[Service::Camera]).listen(&dir).unwrap();
        let path = socket_path(&dir, Service::Camera);
        for (id, method, bytes) in [(1, camera::PHOTO, FAKE_JPEG), (2, camera::VIDEO, FAKE_MP4)] {
            let params = json!({"camera_id": "fake-back", "width": 640, "height": 480, "zoom_tenths": 10,
                "flash": "off", "seconds": 30});
            let answer = ask(&path, &Request::new(id, Service::Camera, method, params));
            let capture: camera::Capture = serde_json::from_value(answer.result.unwrap()).unwrap();
            let data = base64::engine::general_purpose::STANDARD
                .decode(capture.data_base64)
                .unwrap();
            assert_eq!(data, bytes);
            assert_eq!(
                (capture.width, capture.height),
                (FAKE_MEDIA_WIDTH, FAKE_MEDIA_HEIGHT)
            );
        }
        drop(running);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopping_after_the_socket_directory_is_gone_returns() {
        let dir =
            std::env::temp_dir().join(format!("chariox-fake-pack-gone-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let running = FakePack::serving(&[Service::Lock]).listen(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        // Nothing can wake the accept loop through a deleted socket file; the drop must still return.
        drop(running);
    }
}
