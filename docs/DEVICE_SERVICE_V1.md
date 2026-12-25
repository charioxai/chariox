<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->
# Device service v1

Device service v1 is how a Chariox kernel talks to the device-specific parts of the machine it runs on. A
**device pack** is a set of separate programs, in any language, that serve parts of one device (call audio routing,
camera quirks, panel geometry). The kernel finds them through manifests and talks to them over Unix sockets with
JSON messages. Everything a pack does not declare is served by the kernel's own **generic Linux implementation**
(ModemManager, callaudiod, PipeWire, libcamera, sysfs, feedbackd, the kiosk session). A machine without any
manifest is a generic Linux machine and behaves as it did before device packs.

Device service v1 is between the kernel and a pack on the same machine. It is not the client protocol: no client
of the kernel sees it, and it has its own version number.

The wire types, a server loop, the manifest parser and a fake pack are in `packages/device-interface`
(`chariox-device-interface`), licensed **MIT OR Apache-2.0** so a pack program can use them, or just speak the JSON
below, without becoming a work based on the kernel. Pack programs are separate processes; they never link or copy
kernel code.

## 1. Manifests

A pack installs one manifest per pack in `/usr/lib/chariox/devices/<pack>.json` (`CHARIOX_DEVICE_MANIFEST_DIR`
names another directory, for drills). JSON Schema: `packages/device-interface/schema/manifest.schema.json`.

```json
{
  "pack": "example-phone",
  "version": "1.0.0",
  "protocol": 1,
  "services": {
    "audio": "/run/chariox/devices/example-phone/audio.sock",
    "telephony": "builtin:modemmanager"
  },
  "data": {
    "camera": { "flash_leds": ["white:flash"] },
    "display": { "panel": { "width_px": 1080, "height_px": 2280, "cutouts": [] } }
  }
}
```

- `pack`: 1-64 lowercase letters, digits or dashes. `version`: the pack's own version (printable, 1-64).
- `protocol`: the device service version the manifest is written for; `1`, the default. A manifest for another
  version is left out (the kernel logs it).
- `services`: service name to source. A source is either the **absolute path of the Unix socket** the pack's
  program listens on (at most 107 bytes, no `..`), or **`builtin:<name>`**: the pack asks for one of the kernel's
  own implementations and so declares that the device has the part (section 5).
- `data`: per service, an object of device values the kernel's generic implementations use (section 6). A pack
  may give data for a service it does not serve.
- Unknown fields, unknown services and reserved service names are errors: the whole manifest is left out.

The kernel reads the directory once at start, in file-name order. A service declared by two packs is served by the
first file; the conflict is logged. Data for a service comes from the pack that serves it, else from the first pack
that supplies some. What the kernel uses is logged once at start (`device.packs`: packs, refused files,
conflicts, and per service `generic` or the pack and its source).

**Device detection.** A machine has phone calls when a pack declares `telephony`. With manifests installed and no
pack declaring telephony, the machine has no calls. With no manifest at all, the rule before device packs stands:
the kernel follows ModemManager when `mmcli` and `gdbus` are installed.

## 2. Transport

- One Unix stream socket per served service (a program may serve several services on several sockets).
- Messages are JSON objects, **one per line** (UTF-8, `\n`-terminated), at most 64 MiB per line (camera captures
  carry their bytes inline). JSON Schema: `packages/device-interface/schema/message.schema.json`.
- The kernel opens a connection per request, sends one request and reads one response, each within a deadline
  (20 s by default: a sound server profile switch is the slowest thing a pack does). A program must accept several
  requests on one connection too, answering them in order.
- `subscribe` turns a connection into an event stream (section 3).
- A program should set its socket's permissions so only the kernel's user (and root) can connect.

## 3. Messages

**Request** (kernel to pack):

```json
{"v": 1, "id": 7, "service": "audio", "method": "start_call_audio", "params": {"call_id": "3", "audio_use": "person"}}
```

**Response** (exactly one of `result` and `error`, same `id`):

```json
{"v": 1, "id": 7, "result": {"call_id": "3", "playback": "hw:0,3", "capture": "hw:0,5", "sample_rate_hz": 16000,
 "channels": 1, "mode": {"state": "call"}, "audio_use": "person"}}
{"v": 1, "id": 8, "error": {"code": "unsupported", "message": "This phone has no ambient light sensor.", "retryable": false}}
```

**Event** (pack to kernel, on a subscribed connection, after the `subscribe` response `{"result": true}`):

```json
{"v": 1, "service": "telephony", "event": "calls", "data": {}}
```

Error codes:

| code | meaning | retried by the kernel |
|---|---|---|
| `unsupported` | The device has no such part, or the program does not serve this method. | never |
| `invalid_request` | Malformed JSON, missing or invalid parameters. | never |
| `version_mismatch` | The message carries a `v` the program does not speak. | never |
| `busy` | The part exists but is in use (call audio held by another call). | `retryable` decides |
| `failed` | The part refused or failed; `message` says what happened. | `retryable` decides |

The kernel turns a refusal into its own error with code `device_<service>_<code>` (for example
`device_sensors_unsupported`) and the pack's message, and an unreachable program into
`device_<service>_unreachable` (retryable). `unsupported` is the same answer the kernel gives for a part a machine
does not have: off Linux every device area says "Device services need Linux." (`apps/kernel/src/device/unsupported.rs`),
and a Linux machine without a service says the area is absent. Callers handle a pack's `unsupported` the way they
handle an absent area.

**`hello`** (every service, no parameters) answers what the program serves:

```json
{"protocol": 1, "service": "audio", "pack": "example-phone", "pack_version": "1.0.0",
 "capabilities": ["start_call_audio", "stop_call_audio", "set_route", "route", "hand_to_person",
                  "hand_to_kernel_voice", "audio.streams.alsa", "audio.feedback"]}
```

The capability list holds the method names served plus the capability names of section 4.

## 4. Services

Ids of modems and calls are decimal digits. Methods not listed are `unsupported`.

| service | methods (params → result) | events | capabilities |
|---|---|---|---|
| `telephony` | `list_modems` → `[Modem]`; `list_calls {modem_id}` → `[Call]`; `dial {modem_id, number}` → `Call`; `accept {modem_id, call_id}` → `Call`; `hangup {modem_id, call_id}`; `send_dtmf {modem_id, call_id, tones}` | `modems`, `calls` (no data: the kernel lists again) | |
| `sms` | `status` → `{sms_capable, modem_name, reason}`; `list_received` → `[Message]`; `send {number, text}` → `{handle}`; `delete {handle}` | `received` (a `Message`), `modem` (no data: the modem came, went or got ready; the kernel asks `status` and `list_received` again) | |
| `audio` | `start_call_audio {call_id, audio_use}` → `Handle`; `stop_call_audio {call_id}`; `set_route {call_id, muted, speaker}`; `route {call_id}` → `{muted, speaker}` or `null`; `hand_to_person {call_id}`; `hand_to_kernel_voice {call_id}`; `feedback {event, urgency}` | | `audio.streams.alsa`, `audio.feedback` |
| `camera` | `list_cameras` → `[Camera]`; `set_torch {enabled}`; `preview`, `photo`, `video {camera_id, width, height, zoom_tenths, flash, seconds?}` → `Capture` | | |
| `sensors` | `proximity` → `{near}` | `proximity` | reserved: `sensors.ambient_light`, `sensors.orientation` |
| `power` | `battery` → `{present, percent, charging}`; `boost {reason, millis}` | | reserved: `power.suspend`, `power.wakelock` |
| `display` | `panel` → `Panel` or `null`; `backlight` → `{percent}`; `set_backlight {percent}` | | reserved: `display.rotation` |
| `lock` | `screen` → `{blanked}`; `wake` | `screen` (a `{blanked}`) | |

Types (field names exactly as in `packages/device-interface/src/services.rs`):

- `Modem {id, manufacturer, model, voice_capable, state, own_numbers}`; `state` uses ModemManager's modem state
  names (`registered`, `connected`, `searching`, `locked`, `disabled`, ...). Calls other than emergency calls need
  `registered` or a connected state.
- `Call {id, modem_id, number, direction: incoming|outgoing, state: dialing|ringing_out|ringing_in|active|held|waiting|terminated|unknown, state_reason, started_at_ms}`.
- `Message {handle, number, text, timestamp_ms, received}`; `timestamp_ms` is 0 when the modem does not know when
  the text came, never the time it was read. In a `received` event the kernel then takes the time of the event.
- `Handle {call_id, playback, capture, sample_rate_hz, channels, mode, audio_use}`; `audio_use` is `person` (the
  person talks, the phone's microphone stays with the call) or `kernel_voice` (the kernel's voice talks: the
  phone's microphone is cut and the kernel plays into the uplink); `mode` is `{"state": "call"}`,
  `{"state": "refused", "reason": ...}` (the call goes on, the reason is shown on it) or `{"state": "not_used"}`.
  With `audio.streams.alsa`, `playback` and `capture` are ALSA PCMs the kernel opens itself with `aplay`/`arecord`
  (16 kHz mono S16_LE by default) for an agent's voice and remote call audio; without it the kernel opens no stream
  and only a person can talk on the device's calls.
- `feedback {event, urgency: normal|critical}`: sound and vibration for one alert; `event` uses the feedbackd event
  names (`message-new-instant`, `phone-incoming-call`).
- `Camera {id, label, facing: front|back|external, resolutions: [{width, height}], has_flash, min_zoom_tenths,
  max_zoom_tenths, rotation_degrees}`; `flash` is `off|on|auto|torch`; `Capture {mime_type, width, height,
  duration_ms?, data_base64}`. The kernel saves photos and clips itself.
- `Panel {width_px, height_px, corner_radius_px?, cutouts: [{left_px, right_px, top_px, bottom_px?}]}`: the panel
  as the person holds the phone upright, in panel pixels. `bottom_px` is absent when the pack does not know the
  cutout's height (the kiosk's `top_inset` gives it then).

**Reserved.** Service names `platform` (device tree, firmware and kernel modules stay with the board support
package) and `input`, and the capability names above, are reserved for later versions: a v1 manifest may not use
them, a v1 program must not list them, and the kernel answers `unsupported` for them. Ambient light, rotation,
suspend and wake locks have no implementation yet anywhere.

## 5. The kernel side

Each service is a trait in the kernel with a generic implementation and a socket client:

| service | kernel trait | generic implementation (no pack) | socket client | builtins |
|---|---|---|---|---|
| telephony | `calls::ModemBackend` | `MmcliModemBackend` (ModemManager via `mmcli`, signals via `gdbus monitor`) | `device_interface::SocketModemBackend` (+ `calls::watcher::follow_pack_telephony`) | `modemmanager` |
| sms | `messages::sms_backend::SmsBackend` | `ZbusModemSmsBackend` (ModemManager D-Bus) | `SocketSmsBackend` | |
| audio | `calls::CallAudioBridge` (+ `open_streams`) | `GenericCallAudioBridge` (callaudiod + card profiles; no kernel streams), feedbackd for alerts | `SocketCallAudioBridge` | `callaudiod`, `qcom-q6-dsp` |
| camera | `device::camera::CameraBackend` | `LinuxCameraBackend` (PipeWire, libcamera, GStreamer, sysfs flash) with the pack's camera data | `SocketCameraBackend` | |
| sensors | `device_interface::Sensors` | none (`unsupported`) | `SocketSensors` | |
| power | `device_interface::Power` | battery from `/sys/class/power_supply`; no boost | `SocketPower` | |
| display | `device_interface::Display` | panel from the pack's `display.panel` data, backlight from `/sys/class/backlight` | `SocketDisplay` | |
| lock | `device_interface::Lock` | the kiosk screen state file (section 7) | `SocketLock` (+ `screen` events) | `kiosk-screen` |

`builtin:qcom-q6-dsp` is the call audio of a Qualcomm q6 DSP phone (`calls::DspCallBridge`), configured by the
pack's `audio.q6_dsp` data. It stays in the kernel until the pack serves call audio from its own program; it is the
only device-specific implementation left in the kernel, and the kernel knows no device names: every name it uses
comes from the pack's data. The kernel's tests use fakes for every part: `device/test_services.rs`,
`device/test_bus.rs`, `device/camera_mock.rs`, `calls::LoopbackCallBridge`, the gdbus fixtures, and the fake pack.

## 6. Device data

| key | shape | used by |
|---|---|---|
| `audio.q6_dsp` | `{card, capture_pcm, playback_pcm, in_call_switches: [..], routes: [{control, front_end}], mic_mux, mic_cut, voice_stream_socket, voice_outputs: {earpiece, speaker}}`; every field left out keeps the reference value; `voice_outputs` are the DSP's own switches of the call to the two outputs, a card without them moves a call with its profile | `builtin:qcom-q6-dsp` |
| `audio.voice_call_profiles` | `{earpiece, speaker}`: the sound card profile names of the two call routes | earpiece/loudspeaker switch (without it the kernel looks for UCM "Voice Call" profiles naming a microphone and the earpiece or the speaker) |
| `camera.stall_prone_sensors` | `[[node.nick, api.libcamera.path], ..]` | left out of camera discovery (their libcamera node never delivers a frame and stopping it aborts PipeWire) |
| `camera.flash_leds` | `["white:flash", ..]`, LED class names under `/sys/class/leds` | flash and torch (generic default: `white:flash`, `yellow:flash`) |
| `camera.colour` | `{path_prefix, ipa_config_dir?}` | colour calibration for the device's uncalibrated sensors (libcamera tuning directory, `CHARIOX_CAMERA_COLOUR_PROPS_<SENSOR>`, `CHARIOX_CAMERA_VIDEOBALANCE_<SENSOR>`) |
| `display.panel` | `Panel` (section 4) | the display service's `panel` |
| `telephony.health_file` | absolute path without `..` of a file the pack writes | the Inbox notice for calls that stopped ringing (below) |

**`telephony.health_file`.** A modem can lose incoming calls while it looks registered. A pack that repairs this by
itself reports the outcome in one JSON object of at most 4 KiB, replaced by a rename:

```json
{"version": 1, "notify": true, "state": "failed", "reason": "incoming_calls_lost", "updated_at": 1797931000}
```

`notify` is true once the pack gave up and the person has to act, and false otherwise. The kernel raises one Inbox
notice when it turns true and removes it when it turns false; a repair that worked says nothing. The kernel reads
only `version` and `notify`; the other fields are for people who look into a fault, and must hold no phone or card
numbers. The kernel follows the file without polling and never writes it. A missing file, or one it cannot use,
changes nothing.

## 7. The kiosk contract

The kiosk session (phoc + squeekboard + Chromium, `devices/linux-phone/lockdown.sh` and `devices/linux-phone/bundle/lockdown/`) is generic
Linux-phone code. Its interfaces with the kernel and the web app are part of this contract:

- **Start URL parameters** (written by the kiosk launcher, read by `packages/ui-shell/src/terminal-os/kiosk-links.ts`):
  `kiosk=1` (a locked-down device: links to other sites stay inside the app), `machine=<id>` (the machine the
  kiosk shows), `local_wifi=1` (the kiosk's native Wi-Fi panel is available), `top_inset=<css px>` (the height of
  the panel's top cutout in CSS pixels, 1-128; absent on a panel without one). The parameters go in the query,
  before any `#fragment`. The app remembers them for the window across reloads.
- **Panel geometry**: the cutout's width and position come from the display service (`Panel.cutouts`); the web app
  stops carrying a device's numbers in CSS when it reads them from there (Row 1250).
- **On-screen keyboard sentinel**: while the app's own keyboard is active, the document title carries U+2060 WORD
  JOINER; `kiosk-osk-gate` stops squeekboard while the active Wayland toplevel's title carries it.
- **Screen state file**: `$XDG_RUNTIME_DIR/chariox-kiosk-screen.json`,
  `{"screen_blanked": bool, "pid": u32, "in_use": bool, "uses": u64, "talk_pressed_ms": u64}`, written by the kiosk's screen controller
  (`kiosk_screen.py`). It counts only while process `pid` lives. `screen_blanked` is the generic `lock` service; a pack
  that serves `lock` replaces it.
- **Double press of the power key**: a second press within 0.35 s after a short first one asks the phone to listen. The
  screen controller acts when the second press begins: it writes that moment as `talk_pressed_ms` (`CLOCK_BOOTTIME` in
  milliseconds) and leaves the screen lit, whatever the first press did. The value is gone again once the phone is to
  stop listening: after one more press, when the screen goes dark, when a call rings and when the phone is unlocked. The
  kernel records only while the value is there, at most 30 s and 6 s without speech. A pause of 1.2 s ends it, and
  0.5 s after a finished sentence of less than 3 s; until then the screen says "Listening" and no agent has the words.
  An unlocked phone ends locked. A single press never waits for a second one, and during a call there is no
  double press.
- **Talking to the locked phone**: with `talk_while_locked` on and the owner's voice recorded, the sentence is compared
  with that voice. Only if it fits (always, on a phone without a PIN) the words go as a turn of its own to the agent the
  phone's screen reported last with `talk_to`, or to the default Assistant, and the answer is shown and said sentence by
  sentence. With a PIN the turn is marked as spoken on the locked phone. A step of such a turn that reaches other people,
  spends money, deletes for good or touches security or private messages waits for the unlock and then goes on by
  itself; everything else runs. The mark goes along with messages to other agents, with new agents and with the agent's
  own later turns. The person says yes to this once, on the unlocked phone; no agent can.
- **Ring program socket**: `$XDG_RUNTIME_DIR/chariox-ring.sock`, a datagram socket of the pack's ring program, which
  asks the modem itself and plays the ring tone. When a call's Answer button is visible (panel lit, and on the page
  without a cover over it or on the controller's own picture while the page hangs), the kiosk's screen controller sends
  the ModemManager call id (`3`), once for each call and without waiting, so that sound and screen come together. The
  ring program sets its own limit for the wait and rings without the message; without the socket nothing changes.
- **Display program sockets**: two datagram sockets, one JSON word each, sent without waiting and never logged or stored.
  - `$XDG_RUNTIME_DIR/chariox-kiosk-screen.sock` belongs to the kiosk's screen controller; the kernel writes to it.
    `{"drawn": "3"}`: the page has drawn the ringing screen of this ModemManager call id, once for each call; the
    controller then lifts the cover of a locked phone. The page's window title says the same 200 ms later, because Chromium
    holds title changes back. `{"calls": [{"id", "modem_call", "name", "number", "card", "answered_at_ms"}]}`: all calls
    that ring or run now, after every change. `name` is the contact's; `card` is what the ringing card says while it still
    waits for the person, else null.
  - `$XDG_RUNTIME_DIR/chariox-kiosk-press.sock` belongs to the kernel; the screen controller writes to it. `{"answer": id}`,
    `{"decline": id}` and `{"hang_up": id}` name the button pressed on the controller's own picture of a call. The kernel does
    what the same button of the page does, through the same ringing card. `"started"` asks for the calls once more.
  - The controller draws that picture itself while the page hangs (`kiosk_own_picture.py`), one second after a call that
    waits for the person, on a locked and on an unlocked phone. It shows a ringing call only once its `card` waits, so never
    a call without buttons. It goes when the page has drawn the call or the call is over; an unlocked phone then shows what
    was in front before. Its places, sizes and colours are measured on the page's call screen
    (`apps/ui/phone-call-look.mjs`). The mark U+206A in the window title says that the page wears a dark look.
  - While the display is off the page draws its lock screen black. The mark U+206B says that the lock screen is lit. After a
    call on the controller's own picture its clock stays until that mark comes, and a page that is still black one second
    after a wake is covered by the clock.
- **Auto-lock**: `in_use` is true while someone touches the screen or types (the compositor's `ext_idle_notifier_v1`, so
  also in web pages and Apps) and while a video plays (Chromium's `org.freedesktop.ScreenSaver` hold); `uses` counts the
  starts. The file holds no time, no key and no content. The kernel locks after the set time without use, never while a
  call is open. Without `in_use`, or once `pid` is gone, the use is unknown and the kernel locks after the set time.
  The lock refuses only the phone's own screen and connections made on the phone itself; a request of the owner or of the
  owner's agent from another machine is not refused by it.
- **Wi-Fi panel pipe**: the kiosk's Wi-Fi panel runs `chariox --kiosk-wifi` with one request per private pipe
  (`docs/DEVICE_SETTINGS.md`).

## 8. Fake pack

`chariox-fake-device-pack <socket-dir> <manifest-file>` (built from `packages/device-interface`) serves every v1
service from memory on `<socket-dir>/<service>.sock`, writes its manifest, and reads commands on standard input to
drive the device: `ring <number>`, `sms <number> <text>`, `near`/`far`, `blank`/`unblank`, `state`. Point a kernel at
it with `CHARIOX_DEVICE_MANIFEST_DIR=<dir of the manifest file>`. The kernel's tests
(`apps/kernel/src/device/interface/tests.rs`, `device/camera_pack.rs`) run the same fake in process over real
sockets.

## 9. Versioning

A new method, event, capability or data key that old kernels can ignore keeps v1. Anything that changes the
meaning of an existing message, or that an old pack cannot ignore, is v2: the kernel then speaks both for a release,
and manifests say which they are written for (`protocol`).
