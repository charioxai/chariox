# Shared Device Access — Kernel Resource-Lease Design (Row 1404)

Status: **Design for review** (no runtime code or protocol bump in this PR).
Scope: OSS kernel (`apps/kernel`), shared client protocol (`packages/kernel-client`), and all Chariox clients (Phone kiosk, Web, Desktop, CLI).

## 1. Goal and Principles

Every machine running a Chariox kernel exposes physical and interactive shared resources—cameras, microphone, speaker/call audio, screen foreground, browser tab input, cellular phone line, and later GPU/NPU compute. Today each subsystem invents its own ad-hoc mutex, idle timer, or lock-eviction hook, so clients and agents cannot reliably share viewers, see who holds a device, wait without polling, or let a person cleanly take over from an agent.

This design defines **one kernel-owned resource-lease primitive** (`device_leases`) for every shared resource on a machine, obeying four non-negotiable rules:

1. **Kernel authority and device locality (`AGENTS.md` Rules 1, 4, 8):** Leases live exclusively in memory on the kernel running on the machine that physically owns the device. Cloud never holds, proxies, or arbitrates device leases. Leases are never persisted across kernel restarts—if the kernel restarts, every hardware handle is closed and leases start clean.
2. **Three explicit access modes:**
   - **Shared viewing fan-out (`View`)** — many concurrent viewers share one capture pipeline.
   - **Exclusive control lease (`Control`)** — one holder mutates device state, with visible identity (`"Camera: agent researcher in Room build"`), strict **person-over-agent takeover**, fencing tokens, and an explicit `"lease lost"` event.
   - **One-shot action queue (`Action`)** — bounded, prioritized queue for discrete actions (`photo`, `SMS`, single utterance/inference) with definite terminal outcomes.
3. **Automatic liveness cleanup and zero polling:** Every lease, viewer, and queued action is bound to a live holder anchor (client connection, local agent run, or cross-kernel peer TTL). Disconnects, agent exits, or screen locks release resources immediately. Agents and clients wait through kernel events (`chariox.events.yield` and `kernel_resources`), never by polling.
4. **One truthful in-use indicator across every client:** A single `device_activity` resource on the existing Protocol 1006 `kernel_resources` feed drives an iOS-style privacy/in-use pill on Phone, Web, Desktop, and CLI, with one-tap owner takeover or stop.

> **Development-stage rule:** When each subsystem migrates to `device_leases`, its old ad-hoc lock and indicator path is deleted in the same change—no dual-path shims or legacy fallbacks.

---

## 2. Why Today's Per-Subsystem Locks Break Down

| Resource | Current code | Concrete gaps |
|---|---|---|
| **Camera (`o#2451`)** | `device/camera.rs` (`CameraController.capture_lock: tokio::sync::Mutex<()>`, `CameraActivity.actor: Option<String>`), `device/camera_viewfinder.rs` (`ViewfinderStream`), `runtime/app_device_camera_broker.rs` | `actor` is an opaque string (`"ui"` or caller tag)—cannot display `"Camera: agent X in Room Y"`; `ViewfinderStream` stores one scalar `last_delivered_seq`, so two viewers steal frames from each other and one `StopViewfinder` kills the stream for everyone; `pagehide` drops async `StopViewfinder` so the pill relies on a 6 s idle timer (`VIEWFINDER_IDLE_INDICATOR_TIMEOUT`); `capture_lock` has no `Person > Agent` preemption, no bounded queue, and no `lease_lost` event. |
| **Mic** | `voice/conversation.rs` (`VoiceConversations`, `UNWATCHED_GRACE = 15s`), `dictation/mod.rs`, `calls/mod.rs`, `o#2490` lock eviction | Three separate subsystems contend for PipeWire/ALSA input with bespoke eviction logic and no unified in-use pill across clients. |
| **Speaker / Call Audio** | `voice/conversation.rs`, `calls/callaudiod.rs`, `calls/alsa_bridge.rs`, `calls/dsp_bridge.rs`, `device/sound.rs` | Read-aloud TTS, live voice, browser video, and cellular call audio have no shared kernel arbitration or duck/yield contract when a call arrives. |
| **Screen Foreground** | `device/display.rs`, `device/lock.rs`, `device/shell.rs`, `app.open_installed` | Multiple agents or remote surfaces can fight over the foreground window/app on the phone kiosk without a holder identity or person takeover. |
| **Browser Tab Input** | `transport/relay_client/display_pump.rs`, `local_browser/leases.rs`, `runtime/state/owner_handoff_runtime/` | Display viewing fan-out (`display_subscribe`, shared display endpoint) is solid, but tab pointer/keyboard control is isolated from the device-resource model and has no unified in-use indicator or cross-resource takeover semantics. |
| **Phone Line & SMS** | `calls/mod.rs`, `calls/modem.rs`, `messages/mod.rs` | Modem voice call ownership and one-shot `MessagesCommand::Send` are handled in separate managers without a shared queue or unified indicator. |
| **GPU / Local Inference** | `dictation/parakeet.rs`, `dictation/engine.rs` (Whisper), `calls/piper_worker.rs`, future local LLMs | No shared arbitration for scarce VRAM/NPU compute or bounded one-shot inference queueing. |

---

## 3. Architecture Overview

All resource arbitration lives in a new kernel module `apps/kernel/src/device_leases/` instantiated inside `KernelRuntimeState` on the **device-owning kernel**. Local clients, local Room agents, built-in App brokers (`device.camera`, etc.), and remote kernels (via the existing same-owner `RelayPeerRequest` seam from `transport/relay_client/peer_requests.rs`) all call the same `ResourceLeaseManager`.

```mermaid
flowchart LR
    subgraph Clients["Clients (Phone, Web, Mac, CLI)"]
        UI["iOS-style In-Use Pill<br/>+ Takeover / Stop"]
        V1["Viewer A"]
        V2["Viewer B"]
    end

    subgraph Agents["Agents (Local Room or Remote Kernel via RelayPeer)"]
        AG1["Agent X in Room Y"]
        AG2["Agent Z (queued via events.yield)"]
    end

    subgraph OwningKernel["Device-Owning Kernel (Single Authority)"]
        RLM["ResourceLeaseManager<br/>(in-memory, per-ResourceId)"]
        VFan["ViewRegistry<br/>(ref-counted fan-out)"]
        Ctrl["Exclusive Control Slot<br/>(priority + fence + takeover)"]
        ActQ["Bounded ActionQueue<br/>(Person > Agent lanes)"]
        Feed["kernel_resources:<br/>device_activity"]
        Ev["AgentEvent / KernelEvent<br/>(lease_lost, granted, action_finished)"]
        HW["Hardware Drivers<br/>(Camera, PipeWire, Modem, Shell, Browser, GPU)"]
    end

    V1 & V2 -->|"View attach/detach"| VFan
    UI -->|"Control (Person) / Revoke"| Ctrl
    AG1 -->|"Control / Action"| RLM
    AG2 -->|"Wait -> registration_id"| RLM
    RLM --> VFan & Ctrl & ActQ
    VFan & Ctrl & ActQ --> HW
    RLM -->|"push on change (zero poll)"| Feed --> UI
    RLM -->|"event wakeup"| Ev --> AG1 & AG2
```

### Locality and Cross-Kernel Calls

- A resource always belongs to one machine (`kernel_id`). If an agent in a Room on a Mac wants to take a photo or control the camera on the owner's Phone, the Mac kernel forwards the request over the encrypted same-owner `RelayPeerRequest` channel to the Phone kernel.
- The Phone kernel creates and owns the `ResourceLease`, `ViewAttachment`, or `ActionTicket`, enforces priority and preemption locally, and pushes `DeliverResourceEvent` back to the Mac kernel whenever the remote holder's lease is granted, lost, or its queued action completes.
- No lock state is replicated to another kernel or Cloud.

---

## 4. The Three Access Modes

Every `ResourceId` supports a well-defined subset of three orthogonal modes.

### 4.1 Mode 1 — Shared Viewing Fan-Out (`View`)

Many viewers (e.g., Phone kiosk Camera UI, owner's Mac web browser, and an inspecting Room agent) attach to **one** kernel-owned capture pipeline.

- **Lifecycle:**
  - `viewers: 0 -> 1`: kernel starts the single underlying producer pipeline (e.g., one `libcamerasrc` viewfinder or one browser `display_subscribe` encoder group).
  - `viewers: N -> N+1`: attaches a new `ViewerHandle` with its own cursor/backpressure slot; zero extra hardware open, zero auto-exposure reset.
  - `viewers: N -> N-1`: drops only that viewer's cursor; pipeline keeps running undisturbed for the remaining `N-1` viewers.
  - `viewers: 1 -> 0`: if no `Control` lease or `Action` needs the producer warm, kernel immediately tears down the hardware pipeline and clears the in-use indicator.
- **Per-viewer cursors:** Each viewer tracks its own `last_delivered_seq` against the shared latest-frame buffer (or codec stream), so slow viewers drop intermediate frames without blocking fast viewers and viewers never steal frames from each other.
- **No hardware mutation:** A `View` attachment is strictly read-only. Changing lens, flash, zoom, pointer/keyboard input, or starting video recording requires `Control` (or a permitted `Action`).

### 4.2 Mode 2 — Exclusive Control Lease (`Control`)

At most **one** holder per `ResourceId` holds mutable control at a time.

```mermaid
stateDiagram-v2
    [*] --> Idle
    Idle --> Held: acquire(holder, priority)
    Held --> Held: renew / mutate(lease_id, generation)
    Held --> Idle: release() / anchor disconnect / TTL expiry
    Held --> Preempted: higher-priority takeover (Person > Agent, SystemCritical > all)
    Preempted --> Held: new holder granted (generation + 1)\nold holder receives resource_lease_lost
    Held --> QueuedWaiters: same/lower priority acquire(wait=EventDriven)
    QueuedWaiters --> Held: next eligible waiter granted on release\n(wakes via registration_id)
```

- **Priority tiers (strict total order):**
  1. `SystemCritical` — incoming cellular call (`CallManager` seizing `PhoneLine` + `Speaker` + `Mic`), screen lock (`LockService` revoking unlocked-screen leases).
  2. `Person` — authenticated owner on any client surface (Phone kiosk, Web, Desktop, CLI).
  3. `Agent` — any Room agent, Assistant, sub-agent, or workflow node.
- **Takeover rules:**
  - **`Person` vs `Agent` (automatic, zero friction):** If an `Agent` holds `Control` and a `Person` requests `Control`, the kernel **immediately preempts** the agent, bumps `generation`, transfers hardware cleanly (e.g., cancels agent's active camera capture or stops agent's browser input), grants the person the lease, and emits a durable `ResourceEvent::LeaseLost { reason: TakenOverByOwner, taken_by }` to the agent's inbox.
  - **`SystemCritical` vs `Person` or `Agent`:** Immediate preemption (e.g., incoming cellular call preempts voice conversation / dictation; locking the screen revokes device-screen `Camera`, `Mic`, `Speaker`, `ScreenForeground` while preserving an active cellular `PhoneLine` call).
  - **`Person` vs `Person` (explicit confirmation):** If the owner already holds `Control` on another client (e.g., Mac web vs Phone kiosk), `acquire` with `takeover: false` returns `Busy { holder }` so the UI can show `"Camera in use on Miguel's Mac — Take over?"`. Retrying with `takeover: true` preempts cleanly with `LeaseRevokedReason::TakenOverByAnotherClient`.
  - **`Agent` vs `Person` or `Agent` (never preempts):** An agent can never preempt a person or another agent. It either fails fast (`WaitPolicy::FailFast` -> `Busy { holder }`) or enters the event-driven wait queue (`WaitPolicy::Wait { timeout_ms }`) and receives a `registration_id` to pass to `chariox.events.yield`.
- **Fencing tokens (`lease_id` + monotonic `generation: u64`):**
  - Every `Control` grant returns `LeaseFence { lease_id, generation }`.
  - Every mutating command (`CameraCommand::SetSettings`, `CaptureVideo`, browser input dispatch, mic audio upload, screen foreground switch) checks `(lease_id, generation)` against the active lease before touching hardware.
  - Any in-flight command from a preempted agent arrives with a stale generation and is rejected atomically with `code: "resource_lease_lost"`—it can never race the person who just took over.

### 4.3 Mode 3 — One-Shot Action Queue (`Action`)

For short, self-contained device actions (`Camera::CapturePhoto`, `PhoneLine::SendSms`, `Speaker::SpeakUtterance`, `Gpu::RunInference`) that do not need a sustained interactive lease.

- **Two-lane bounded queue per resource:**
  - `Person` lane is always drained ahead of `Agent` lane.
  - Bounded capacity (default `16` queued actions per resource; `4` for slow hardware like `Camera`/`Gpu`) so runaway agents fail clearly with `code: "resource_queue_full"` instead of building unbounded backlogs.
  - Per-action `deadline_ms` (capped per resource, e.g., `45 s` for `Camera::CapturePhoto`, `30 s` for `Messages::SendSms`, `60 s` for `Gpu`). Expired queued actions are evicted before execution with `ActionOutcome::TimedOut`.
- **Definite outcomes:** Every submitted action terminates in exactly one state:
  - `Completed { result }` — action succeeded; returns the concrete payload (e.g., `CameraMediaItem`, SMS `message_id`).
  - `Failed { code, message }` — hardware or provider error; never silently dropped.
  - `Cancelled` — caller cancelled or disconnected while queued.
  - `TimedOut` — exceeded deadline while waiting in queue or executing.
  - `Preempted { taken_by }` — a `SystemCritical` or `Person` control takeover superseded a queued/running agent action.
- **Inline fast-path + event-driven wait:**
  - If the action can run and finish within the caller's short inline window (default `2 s` for agents, or full `deadline_ms` for interactive owner requests), it returns the terminal `ActionOutcome` directly.
  - Otherwise it returns `ActionTicket { action_id, position, registration_id }` so an agent calls `chariox.events.yield` on `registration_id` and wakes on `resource_action_finished` with zero polling.

### 4.4 Per-Resource Policy Matrix

| `ResourceId` | `View` fan-out | `Control` (exclusive) | `Action` queue | `Action` vs active `View` / `Control` | Lock-screen behavior (`device/lock.rs`) |
|---|---|---|---|---|---|
| `Camera { device_id }` | Multi-viewer live viewfinder frames (`ViewfinderStream` per-viewer cursor) | Lens, zoom, flash/torch, settings, video recording | `CapturePhoto`, bounded `CaptureVideo` | `CapturePhoto` runs on shared viewfinder pipeline without dropping viewers; queues behind active `Control` recording (or `Busy` if `FailFast`) | Revokes `device_screen` `View` & `Control` (`ScreenLocked`); cancels queued device-screen actions |
| `Mic { device_id }` | Read-only audio level / live transcription observer | Dictation, Live Voice Conversation, Call TX audio | Short bounded recording clip (optional) | Queues behind active `Control`; `PhoneLine` call (`SystemCritical`) preempts Dictation/Voice | Revokes `device_screen` `Control` (`o#2490` generalized), **exempts** active `PhoneLine` call |
| `Speaker { device_id }` | Optional audio monitor / caption mirror | Call RX audio, Live Voice output, Browser media playback | `SpeakUtterance` (read-aloud / notification chime) | `PhoneLine` call (`SystemCritical`) preempts/mutes non-call playback; `SpeakUtterance` queues behind active speech or ducks media | Revokes `device_screen` voice playback; **exempts** active `PhoneLine` call and ringer/alarm |
| `ScreenForeground { seat }` | Screen preview / mirror (read-only) | Foreground app/window focus on kiosk/desktop | One-shot `OpenApp` / `FocusSurface` | `Person` touch/navigation immediately preempts `Agent` foreground lease | Revokes `Agent` foreground lease; lock screen holds `SystemCritical` |
| `BrowserTabInput { tab_id }` | Multi-viewer `display_subscribe` frames (existing shared display) | Pointer, keyboard, scroll, navigation control on the tab | Atomic DOM/step action (`owner_handoff` remains owner-only) | `View` always allowed alongside `Control`; `Person` click/key in tab immediately preempts `Agent` input lease | Revokes `device_screen` viewer/control; remote owner clients unaffected |
| `PhoneLine { modem_id }` | Call status / live transcript feed (`calls` resource) | Active cellular voice call (dial, answer, hangup, DTMF) | `SendSms` (serialized modem send) | `SendSms` uses modem signaling queue without dropping active voice call; incoming call (`SystemCritical`) preempts agent outbound dial | **Never** revoked by screen lock (calls continue while locked) |
| `Gpu { device_id }` *(future)* | Telemetry / utilization meter | Exclusive model residency / interactive decode | `RunInference` (Whisper/Parakeet/Piper/LLM batch) | One-shot inference jobs share bounded FIFO with `Person` interactive STT/TTS ahead of background `Agent` jobs | Unaffected by screen lock |

---

## 5. Holder Identity, Liveness, and Event-Driven Waits

### 5.1 Structured Holder Identity

`CameraActivity.actor: Option<String>` is replaced everywhere by a structured `ResourceHolder` computed by the kernel from authenticated caller identity (`KernelCaller` / `PeerAgentStamp`)—clients and agents cannot spoof it:

- **`OwnerClient`:** `owner_user_id`, `client_id`, `surface` (`PhoneKiosk | Web | Desktop | Cli`), `device_label` (e.g., `"Miguel's Mac"` or `"Phone"`).
- **`RoomAgent`:** `kernel_id`, `room_id`, `room_label`, `agent_id`, `agent_label`.
- **`SystemService`:** `IncomingCall | ScreenLock | BuiltinRinger`.

One kernel formatter produces the canonical human-readable label sent in `device_activity` and `Busy` errors:

- `RoomAgent` -> `"Camera: agent researcher in Room build"`
- `OwnerClient` -> `"Camera: Miguel (Phone)"` or `"Mic: Miguel (Mac)"`
- `SystemService` -> `"Phone line: active call"`

### 5.2 Automatic Release on Disconnect or Death (`LeaseAnchor`)

Leaks are structurally impossible because every `ViewAttachment`, `ResourceLease`, and `ActionTicket` holds a `LeaseAnchor`:

1. **Local socket / relay client (`Anchor::ClientConnection { connection_id }`):** Registered with the transport connection's teardown hook (Unix socket close or relay subscription close). When the client disconnects, `ResourceLeaseManager::on_connection_closed(connection_id)` runs immediately:
   - `View` attachments drop immediately (`0 s` grace—reconnecting clients simply re-attach).
   - `Control` leases held by a `Person` over WAN relay may use an optional short reconnect grace (`5 s`, configurable per resource, `0 s` for local kiosk/Unix socket) before auto-release with `LeaseRevokedReason::HolderDisconnected`, preventing accidental drop on a brief cellular blip while guaranteeing bounded cleanup.
   - Queued `Action` entries for a closed client with `cancel_on_disconnect: true` are cancelled immediately.
2. **Local Room agent (`Anchor::LocalAgent` — distinct anchors for active leases vs pending waits/actions):**
   - **Active `Control` / `View` leases** bind to `Anchor::LocalAgentLease { session_id, agent_id, provider_run_id, scope }`:
     - `LeaseScope::Turn` (default for short tool leases): released automatically when the provider turn settles, fails, **or yields** (`chariox.events.yield`), so a yielded/asleep agent never holds live hardware hostage while waiting on another event.
     - `LeaseScope::Work { work_id }` or `LeaseScope::AgentLifetime`: explicitly requested for sustained multi-turn monitoring or control across yielded turns; released automatically when the owning `work_id` settles/cancels, `ProviderRunState::Ended`, agent stop/cancel/delete, or Room close.
   - **Pending `Control` waiters & queued `Action` tickets** bind to `Anchor::LocalAgentWork { session_id, agent_id, work_id }` (**`Work`/`Task`-owned, NOT turn-scoped!**):
     - Because `chariox.events.yield` intentionally ends the current provider turn while waiting on live registrations (`docs/AGENT_WAKES.md`), yielding **never** cancels a pending waiter or queued action. They remain live across yielded turns and are cancelled only on explicit `CancelResourceAction` / waiter cancellation, deadline expiry, owning `work_id` completion/cancellation, agent stop/delete, or Room close.
     - When a pending `Control` waiter is later promoted and wakes the agent into a new turn (`resource_lease_granted`), the newly granted `ResourceLease` binds its `LeaseAnchor` to that waking turn (for `LeaseScope::Turn`) or to the owning work/agent lifetime (`LeaseScope::Work` / `LeaseScope::AgentLifetime`), with a bounded unacknowledged-wake guard (`30 s`) so an agent that fails to start its wake turn cannot strand the lease.
   - All agent anchor hooks are wired directly into `KernelRuntimeState` turn/work/agent lifecycle transitions and `shutdown_cleanup()`.
3. **Cross-kernel remote holder (`Anchor::RemotePeer { peer_kernel_id, remote_holder_id, ttl_ms }`):**
   - Device kernel assigns a bounded lease TTL (`15 s`).
   - Caller's home kernel runs one lightweight renewal task per active remote lease (renews every `5 s` while its local `LocalAgent` or `ClientConnection` anchor is alive; stops renewing immediately when the local holder dies or sends explicit `ReleaseRemoteResource`).
   - If the remote kernel disconnects or misses renewal, the device kernel's single timer wheel expires the lease at `expires_at_ms` with `LeaseRevokedReason::HolderDisconnected` and wakes the next queued waiter.
4. **Screen lock (`device/lock.rs` watch channel):**
   - `ResourceLeaseManager` subscribes once to the kernel's `lock_changes: watch::Receiver<bool>` channel. On `unlocked -> locked`, it revokes every `device_screen` lease whose resource policy has `revoke_on_screen_lock = true` with `LeaseRevokedReason::ScreenLocked`.

### 5.3 Zero-Polling Wait for Agents and Clients

- **Agents (`chariox.events.yield`):**
  - `ResourceLeaseManager` integrates as a first-class wake source alongside `timer`, `process`, and `child_finished` in the kernel's agent event/registration engine (`AgentWakeKind::ResourceLease` and `AgentWakeKind::ResourceAction`).
  - Waiting on a busy `Control` lease or a queued `Action` creates a live `registration_id` (`resource-lease-<id>` / `resource-action-<id>`).
  - The agent calls `chariox.events.yield` with that `registration_id` and ends its provider turn; the pending waiter or queued action remains live under its `Work`/`Task` anchor (`Anchor::LocalAgentWork`) across the yield.
  - When the resource frees (or the action finishes, times out, or is preempted), the kernel posts an inbox event (`resource_lease_granted`, `resource_lease_lost`, or `resource_action_finished`) and wakes the agent in a new turn, binding any newly granted `Turn`-scoped `Control` lease to that wake turn.
  - **Mid-hold preemption (`resource_lease_lost`):** Even while an agent is actively running a turn (or idle holding an `AgentLifetime` lease), a `Person` takeover posts `resource_lease_lost` to the agent's inbox immediately (with `urgent: true` if the agent is actively using the device in a running turn) so the agent stops trying to use the device instead of looping on errors.
- **Clients (`kernel_resources` + `KernelEvent`):**
  - Clients subscribe to `"device_activity"` on `kernel_resources` for the in-use pill and holder list.
  - Active `Control` / `View` clients receive `KernelEvent::ResourceLeaseLost` directly on their open subscription when preempted, so the UI immediately transitions from active controls to `"Taken over by Miguel (Phone)"` or read-only viewing.

---

## 6. iOS-Style In-Use Indicator Across Every Client

Today, only Camera exposes an ad-hoc `CameraActivity` inside `DeviceArea::Camera`, so a Phone or Web top bar has to watch camera-specific state and cannot show mic, speaker, browser tab control, screen foreground, or phone line uniformly.

With `device_leases`, `apps/kernel/src/transport/kernel_resource_feed.rs` gains one new `FeedResource`:

- **Resource name:** `"device_activity"` (`FeedResource::DeviceActivity`), `params: {}`.
- **Change signal:** `ResourceLeaseManager` notifies `KernelResourceChanges` (or a dedicated `watch::Sender<u64>` subscribed by `kernel_resource_feed.rs`) on every acquire, release, takeover, viewer count transition (`0 <-> >0`), or queue depth change. Zero polling, zero periodic timer.
- **Authorization:** Same owner-level read authorization as `device_areas` / `calls`.
- **Client UX contract (Phone kiosk, Web, Desktop, CLI):**
  - **Compact status pill (always visible when `active.len() > 0`):**
    - Colored dot + icon per active `ResourceKind`: green (`camera`), orange (`mic`), teal (`phone_line`), blue (`screen_foreground` / `browser_tab_input`), violet (`gpu`).
    - When an **agent** holds any sensor (`camera`, `mic`, `screen_foreground`), the pill highlights with the agent's short name (`"Camera · researcher"`).
  - **Expanded popover on tap/click:**
    - Lists every active resource entry with canonical label (`"Camera: agent researcher in Room build"`), mode (`Controlling` / `2 viewers` / `1 queued`), elapsed duration (`since_ms`), and machine name when viewing a remote kernel.
    - Provides owner actions right in the popover:
      - **"Take over"** (sends `AcquireResourceLease { takeover: true }` or opens the owning app with takeover).
      - **"Stop"** (sends `RevokeResourceLease { lease_id }`, immediately freeing hardware and sending `resource_lease_lost` to the holder).
  - **Multi-machine visibility:** Each client already keeps a `kernel_resources` subscription per connected kernel, so the owner on Mac sees `"Phone · Camera: agent researcher in Room build"` and can stop or take over remotely in one click.

---

## 7. Exact Rust and Protocol Types

### 7.1 Module Layout (`apps/kernel/src/device_leases/`)

Keep one job per file (`AGENTS.md` clean-code rule):

- `mod.rs` — public facade (`ResourceLeaseManager`) wired into `KernelRuntimeState`
- `types.rs` — core domain types (`ResourceId`, `ResourceHolder`, `ResourceLease`, `LeaseFence`, `ActionOutcome`, `DeviceActivitySnapshot`)
- `policy.rs` — per-resource policy table (priority, lock-screen revocation, queue limits, default/max TTLs)
- `views.rs` — `ViewRegistry` (ref-counted fan-out, per-viewer cursors, `0 <-> 1` producer hooks)
- `control.rs` — exclusive control slot, priority preemption, fencing validation, event-driven waiter queue
- `actions.rs` — bounded two-lane (`Person` > `Agent`) one-shot `ActionQueue` with deadline eviction
- `anchors.rs` — `LeaseAnchor` registry for connection-drop, agent-exit, screen-lock, and remote-peer TTL cleanup
- `peer.rs` — cross-kernel forwarding + remote lease renewal loop (`RelayPeerRequest`)

### 7.2 Core Rust Types (`apps/kernel/src/local/api/types/device_leases.rs`)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    Camera,
    Mic,
    Speaker,
    ScreenForeground,
    BrowserTabInput,
    PhoneLine,
    Gpu,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResourceId {
    Camera {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
    },
    Mic {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
    },
    Speaker {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
    },
    ScreenForeground {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seat: Option<String>,
    },
    BrowserTabInput {
        tab_id: String,
    },
    PhoneLine {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        modem_id: Option<String>,
    },
    Gpu {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        device_id: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HolderPriority {
    Agent = 1,
    Person = 2,
    SystemCritical = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientSurface {
    PhoneKiosk,
    Web,
    Desktop,
    Cli,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemResourceActor {
    IncomingCall,
    ActiveCall,
    ScreenLock,
    Ringer,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResourceHolder {
    OwnerClient {
        owner_user_id: String,
        client_id: String,
        surface: ClientSurface,
        display_label: String,
    },
    RoomAgent {
        kernel_id: String,
        room_id: String,
        room_label: String,
        agent_id: String,
        agent_label: String,
    },
    SystemService {
        actor: SystemResourceActor,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseFence {
    pub lease_id: String,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLease {
    pub fence: LeaseFence,
    pub resource: ResourceId,
    pub holder: ResourceHolder,
    pub holder_label: String,
    pub priority: HolderPriority,
    pub acquired_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum LeaseRevokedReason {
    TakenOverByOwner { taken_by: ResourceHolder, taken_by_label: String },
    TakenOverByAnotherClient { taken_by: ResourceHolder, taken_by_label: String },
    PreemptedBySystem { actor: SystemResourceActor },
    OwnerStopped,
    ScreenLocked,
    HolderDisconnected,
    Expired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum WaitPolicy {
    FailFast,
    Wait { timeout_ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum LeaseScope {
    /// Active granted lease ends when the owning provider turn ends (including on yield).
    /// Pending waiters and queued actions remain `Work`-owned across yielded turns.
    Turn,
    /// Active granted lease persists across yielded turns until `work_id` settles or cancels.
    Work { work_id: String },
    /// Active granted lease persists until explicit release, preemption, or agent exit.
    AgentLifetime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AcquireResourceLeaseOutcome {
    Granted {
        lease: ResourceLease,
    },
    Waiting {
        wait_id: String,
        registration_id: String,
        position: u32,
        current_holder: ResourceHolder,
        current_holder_label: String,
    },
    Busy {
        current_holder: ResourceHolder,
        current_holder_label: String,
        can_takeover: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ActionOutcome {
    Completed {
        result: serde_json::Value,
    },
    Failed {
        code: String,
        message: String,
    },
    Cancelled,
    TimedOut,
    Preempted {
        reason: LeaseRevokedReason,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionTicket {
    pub action_id: String,
    pub resource: ResourceId,
    pub position: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_id: Option<String>,
    pub deadline_ms: u64,
}

/// Pushed over Protocol 1006 `kernel_resources` under resource name `"device_activity"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceActivitySnapshot {
    pub kernel_id: String,
    pub revision: u64,
    pub active: Vec<ResourceActivityEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceActivityEntry {
    pub resource: ResourceId,
    pub label: String, // e.g. "Camera: agent researcher in Room build"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<ResourceLease>,
    pub viewer_count: u32,
    pub viewers: Vec<ResourceHolder>,
    pub queued_actions: u32,
    pub waiting_controllers: u32,
    pub recording: bool,
    pub since_ms: u64,
}
```

### 7.3 Wire Requests, Responses, and Events

**Local daemon protocol (`apps/kernel/src/local/api/types/request.rs` & `response.rs`):**

```rust
// LocalDaemonRequest additions
GetDeviceActivity(GetDeviceActivityRequest),
AcquireResourceLease(AcquireResourceLeaseRequest), // { resource, takeover: bool, wait: WaitPolicy, ttl_ms: Option<u64>, scope: LeaseScope }
RenewResourceLease(RenewResourceLeaseRequest),     // { fence: LeaseFence, ttl_ms: Option<u64> }
ReleaseResourceLease(ReleaseResourceLeaseRequest), // { fence: LeaseFence }
RevokeResourceLease(RevokeResourceLeaseRequest),   // owner-only Stop button: { resource, lease_id: Option<String> }
AttachResourceView(AttachResourceViewRequest),     // { resource }
DetachResourceView(DetachResourceViewRequest),     // { view_id: String }
CancelResourceAction(CancelResourceActionRequest), // { action_id: String }

// LocalDaemonResponse additions
DeviceActivity { activity: DeviceActivitySnapshot },
ResourceLeaseResult { outcome: AcquireResourceLeaseOutcome },
ResourceLeaseRenewed { lease: ResourceLease },
ResourceLeaseReleased { lease_id: String },
ResourceLeaseRevoked { resource: ResourceId, revoked_lease_id: Option<String> },
ResourceViewAttached { view_id: String, resource: ResourceId, initial_seq: u64 },
ResourceViewDetached { view_id: String },
ResourceActionCancelled { action_id: String },
```

**Real-time kernel events (`apps/kernel/src/transport/kernel_protocol.rs` `KernelEvent`):**

- `ResourceLeaseLost { resource: ResourceId, fence: LeaseFence, reason: LeaseRevokedReason }` — delivered immediately to the preempted client or agent inbox.
- `ResourceLeaseGranted { wait_id: String, lease: ResourceLease }` — delivered when a queued waiter becomes the active controller.
- `ResourceActionFinished { action_id: String, resource: ResourceId, outcome: ActionOutcome }` — delivered when a queued one-shot action finishes.
- `KernelResourceChange::Snapshot { resource: "device_activity", ... }` — already carried by the existing `kernel_resources` event envelope (no new subscription scope required!).

**Relay peer protocol (`apps/kernel/src/transport/relay_peer.rs`, cross-kernel same-owner calls):**

- `PeerAcquireResourceLease`, `PeerRenewResourceLease`, `PeerReleaseResourceLease`, `PeerRevokeResourceLease`, `PeerSubmitResourceAction`, `PeerCancelResourceAction` (A -> device kernel B).
- `DeliverPeerResourceEvent { delivery_id, event: PeerResourceEvent }` (device kernel B -> A, reuses the exact same `send_same_owner_peer_request` seam as `PEERS_P5.md`).

**Agent surface (`agent_context_budget.json` = 0 B added to `tools/list`):**

- Agents do **not** get a new eager MCP tool! Existing on-demand room/device commands (`camera`, `calls`, `settings`, `messages`, browser tools) acquire leases or enqueue actions transparently inside the kernel, and expose one on-demand room command (`device leases` / `device lease release`) under the existing `chariox.room.run_command` registry.
- When an agent command must wait on a busy resource or queued action, its result returns `{ "status": "waiting", "registration_id": "resource-..." }` and the agent uses the existing `chariox.events.yield` tool.

**Protocol version numbers (applied when Phase 0 code lands, not in this design PR):**

- Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (`apps/kernel/src/local/api/types.rs`, currently `1040` on `main` / `1041` on Friday rolling) and `RELAY_PEER_PROTOCOL_VERSION` (`apps/kernel/src/transport/relay_peer.rs`, currently `463`), then run `pnpm protocol:generate` and `pnpm protocol:rehash` per `AGENTS.md`.

---

## 8. Concrete Migration Plan (Starting from Camera `o#2451`)

Each phase is a self-contained PR that deletes the old lock path it replaces in the same change.

### Phase 0 — Core Engine & `device_activity` Feed (No Subsystem Migrated Yet)

1. Add `apps/kernel/src/device_leases/` (`ResourceLeaseManager`, `ViewRegistry`, `ActionQueue`, `LeaseAnchor` cleanup hooks, `lock_changes` subscription).
2. Wire `ResourceLeaseManager` into `KernelRuntimeState`, connection-close hooks (`runtime_transport`), and agent lifecycle teardown (`ProviderRunState::Ended`, stop/cancel/delete).
3. Add `FeedResource::DeviceActivity` (`"device_activity"`) in `apps/kernel/src/transport/kernel_resource_feed.rs`.
4. Add `AgentWakeKind::{ResourceLease, ResourceAction}` so `chariox.events.yield` can wait on resource grants and queued actions.
5. Bump protocol versions once and add focused conformance/hash tests.

### Phase 1 — Camera (`o#2451`) Migration (First Real Consumer)

Directly replaces today's ad-hoc camera lock in `apps/kernel/src/device/camera.rs`, `camera_viewfinder.rs`, and `runtime/app_device_camera_broker.rs`:

1. **Multi-viewer fan-out in `ViewfinderStream` (`apps/kernel/src/device/camera_viewfinder.rs`):**
   - Replace the single scalar `Session.last_delivered_seq: u64` with a `HashMap<ViewerId, u64>` keyed by `view_id` from `ViewRegistry`.
   - `try_take_ready(key, viewer_id)` and `next_frame(key, viewer_id)` read against that viewer's cursor so Phone kiosk + Mac Web + an agent can all view live viewfinder frames simultaneously off **one** `libcamerasrc` pipeline without stealing frames.
   - Start pipeline when `ViewRegistry` transitions `0 -> 1`; stop pipeline only when `ViewRegistry` reaches `0` **and** no `Control` lease holds the camera open.
2. **Replace `CameraController.capture_lock` & `CameraActivity` (`apps/kernel/src/device/camera.rs`):**
   - Delete `capture_lock: tokio::sync::Mutex<()>`, `in_flight_captures`, and `VIEWFINDER_IDLE_INDICATOR_TIMEOUT` (6 s timer hack).
   - `StartViewfinder` / `StopViewfinder` become `AttachResourceView` / `DetachResourceView` bound to the caller's `LeaseAnchor` (closing a tab drops the connection anchor and releases the viewer immediately—no 6 s stale pill!).
   - `SetSettings` (lens, flash/torch, zoom, resolution, mode) and `CaptureVideo` require `Mode::Control` on `ResourceId::Camera { device_id }` (implicitly acquiring a short `Control` lease if the caller is a `Person` and none is held, preempting any `Agent` controller immediately and emitting `resource_lease_lost`).
   - `CapturePhoto` submits a `Mode::Action` one-shot to `ActionQueue` (`Person` lane ahead of `Agent` lane):
     - If viewfinder is already running (`View` active, no conflicting recording `Control`), captures directly through the warm pipeline with zero viewer disruption (preserving `o#2451`/`o#2493` sub-second ZSL speed).
     - If a `Person` is actively recording video (`Control`), an agent's `CapturePhoto` queues cleanly behind the recording (returning `registration_id` for `chariox.events.yield`) or returns `Busy { current_holder_label: "Camera: Miguel (Phone)" }` under `FailFast`.
   - Project `CameraState.activity` directly from `ResourceLeaseManager::snapshot(ResourceId::Camera { .. })` instead of maintaining a separate `InnerState.active`.
3. **Structured holder in `AppDeviceCameraBroker` (`apps/kernel/src/runtime/app_device_camera_broker.rs`):**
   - Stop passing hardcoded `"ui"` to `handle_camera_for_actor`; resolve the real `ResourceHolder::OwnerClient` from the App broker's authenticated caller context, and resolve `ResourceHolder::RoomAgent` in `apps/kernel/src/transport/runtime_tools/camera.rs` (`camera` room command).
4. **Clients (Cloud Web / Phone Kiosk / Camera App):**
   - Camera App (`apps/camera/ui/`) attaches a `view_id` on open, passes `view_id` on preview frame requests, and shows an inline banner + **"Take over"** button if `SetSettings`/`CaptureVideo` returns `Busy` or `ResourceLeaseLost`.
   - Phone/Web top-bar status pill switches from camera-specific state to `kernel_resources` `"device_activity"`, immediately gaining the unified iOS-style indicator with `"Camera: agent X in Room Y"`, viewer count, and **"Stop" / "Take over"**.

### Phase 2 — Mic, Speaker/Call Audio, and Phone Line / SMS

- Migrate `VoiceConversations` (`voice/conversation.rs`), `DictationService` (`dictation/mod.rs`), `CallManager` (`calls/mod.rs`), and `MessagesService` (`messages/mod.rs`) onto `ResourceId::{Mic, Speaker, PhoneLine}`.
- Replace `o#2490`'s bespoke lock-eviction plumbing in `voice/conversation.rs` and `dictation/mod.rs` with the generic `revoke_on_screen_lock` rule in `device_leases/policy.rs`.
- Incoming cellular call (`SystemCritical`) cleanly preempts Dictation/Live Voice `Mic` + `Speaker` leases with `LeaseRevokedReason::PreemptedBySystem { actor: IncomingCall }`, while `MessagesCommand::Send` uses `PhoneLine`'s `ActionQueue` with definite delivery/failure outcomes.

### Phase 3 — Screen Foreground & Browser Tab Input

- Bind Phone kiosk foreground window switches (`app.open_installed`, shell focus) to `ResourceId::ScreenForeground` so agents cannot yank the screen away from the person, and the person touching the screen immediately takes over with `resource_lease_lost`.
- Unify browser tab input arbitration (`local_browser/leases.rs` + `display_pump.rs`) onto `ResourceId::BrowserTabInput { tab_id }`, preserving the existing multi-viewer `display_subscribe` fan-out as `Mode::View` while surfacing `"Browser: agent X in Room Y"` in the same `device_activity` pill.

### Phase 4 — GPU / Local Inference

- Gate local `WhisperEngine`, `Parakeet`, `Piper`, and future local LLM jobs through `ResourceId::Gpu`, giving interactive `Person` dictation/voice priority over background `Agent` batch inference in the bounded `ActionQueue`.

---

## 9. Testing and Real-Path Verification Plan

When implementation begins, each phase must prove every invariant through real entry points (`AGENTS.md`):

1. **Core engine unit & concurrency tests (`device_leases`):**
   - Multi-viewer fan-out: 3 concurrent viewers receive independent frames from 1 producer; detaching 2 keeps producer live; detaching the 3rd stops producer immediately.
   - Priority & takeover: `Person` preempts `Agent` immediately, bumps `generation`, rejects stale agent mutation with `resource_lease_lost`, and delivers `ResourceEvent::LeaseLost` to agent inbox.
   - `Person` vs `Person`: `takeover: false` returns `Busy { can_takeover: true }`; `takeover: true` transfers lease and emits `TakenOverByAnotherClient`.
   - `Agent` vs `Person`/`Agent`: never preempts; `WaitPolicy::Wait` returns `registration_id`, wakes via `chariox.events.yield` upon release (zero polling).
   - Action queue: `Person` lane drains before `Agent` lane; queue full returns `resource_queue_full`; deadline expiry returns `ActionOutcome::TimedOut`; every action produces a definite terminal outcome.
   - Liveness cleanup: closing client socket, ending agent turn/run, locking screen, or expiring remote peer TTL releases leases immediately and wakes the next waiter.
2. **Phase 1 real-path Camera drill (real kernel + Phone/Web clients + Room agent):**
   - Two clients watch Camera viewfinder simultaneously -> single `libcamerasrc` process verified; closing Client A leaves Client B streaming smoothly; closing Client B stops `libcamerasrc` immediately (`0 s`, not 6 s).
   - Agent acquires Camera control -> Phone & Mac both show `"Camera: agent <name> in Room <room>"` in the in-use pill -> Person taps Camera / **Take over** -> agent receives `resource_lease_lost`, stale agent capture is rejected, and Person controls Camera smoothly.
   - Agent queues `CapturePhoto` while Person records a 3 s video -> agent yields on `registration_id` -> wakes automatically once video finishes with the captured photo path.

---

## 10. Open Decisions for Review

Recommended defaults are listed first; feedback is needed only if any default should change before Phase 0 starts:

1. **WAN relay reconnect grace for `Person` `Control` leases:** Default **`5 s`** for remote relay clients (`0 s` for local kiosk/Unix sockets and `0 s` for `View` attachments), so brief cellular handoffs do not drop an active video recording or call while stale leases still clear quickly.
2. **Agent `Control` lease scope default:** Default active granted leases to **`Turn`** scope (auto-releases when the provider turn settles or yields, preventing idle/asleep agents from camping on hardware) unless the caller explicitly requests `Work` or `AgentLifetime`, while **pending `Control` waiters and queued `Action` tickets are always `Work`-owned** so `chariox.events.yield` retains them cleanly across yielded turns.
3. **Cross-kernel remote lease TTL:** Default **`15 s`** TTL with **`5 s`** home-kernel renewal heartbeat (matches existing peer liveness intervals without adding noisy traffic).
4. **Camera `CapturePhoto` during `Person` `Control` (non-recording viewfinder open):** Default to **allow** (queued as a `Mode::Action` on the warm viewfinder pipeline if the camera policy allows agents, while **blocking/queueing** during active video recording) so `"take a photo"` from an assistant still works seamlessly even if the Camera app happens to be open on the viewfinder.
