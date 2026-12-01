# Apps v2 Stage 1 Completion Plan (Pre-Publish & Distribution)

Status: **Proposed for independent review** · 2026-12-01  
Base heads: OSS `chariox` `4e687b858d` (Landing 15), Cloud `chariox-cloud` `f6f3584177a` (L15 pin).  
Scope: Everything required to finalize **Apps v2 Stage 1** before starting Stage 2 (App Library, Developer Center, TUF distribution, and developer subscription enforcement).

---

## 1. Executive Summary & Owner Decisions (2026-12-01)

This plan consolidates the prior Apps v2 plans (`spikes/wasm/APPS_V2_PLAN.md`, `docs/APPS_V2_CONTRACTS.md`, `docs/APP_VIEW_HOST_AV1.md`, `docs/APP_VIEW_DELIVERY_AV2.md`, `docs/APPS_DEV_PUSH.md`) with owner decisions made on **2026-12-01** to clear all remaining ambiguity before implementation:

1. **Dual backend runtime behind one unified `.cxapp` v2 contract (user-transparent):**
   - **Pinned Node.js LTS (V8)** worker (`runtime.engine: "node"`) for JavaScript/TypeScript web-style Apps — chosen over QuickJS-in-WASM (~8–14.5× slower on JS compute, single-maintainer toolchain) and over Deno (~95% vs. 100% npm/Node ecosystem compatibility).
   - **Wasmtime (WASM)** worker (`runtime.engine: "wasm"`) for Rust, C, C++, and future compiled/multi-language programs (`docs/APPS_ANY_PROGRAM_PLAN.md`).
   - QuickJS-in-WASM is retired once TypeScript Apps move to the Node worker.
   - Everything above the worker wire protocol (`FD3`/`FD4`) stays 100% unified: one `.cxapp` v2 archive/signing format, one capability/approval system, one kernel broker, one client-rendered view host, and one agent action/tool model. From the user's perspective, the backend runtime is invisible.
2. **Three-pillar third-party service architecture (explicit separation):**
   - **Plugins (MCPs):** Stateless request/response REST and tool calls for agents. No UI, no App required.
   - **Event Generators & Event Delivery (`chariox-aegs-*` + `chariox-aeds`):** Standalone notification/event ingestion and routing to people, agents, and workflows — **must work with or without an App installed** (e.g. urgent security update notifications delivered directly without installing any App).
   - **Apps:** Interactive UI + durable data processing/storage (+ optional in-app brokered agents). An App may layer filtering, routing, and UI on top of an event generator (`capabilities.eventRouting`), never making an App mandatory for event delivery.
3. **Apps never directly prompt or spawn Chariox agents:**
   - Apps only emit events — either filtered from external generators (e.g., routing PRs from repo A to workflow 1 and repo B to workflow 2) or fired on an App schedule (e.g., morning news summary at 08:00).
   - The kernel delivers emitted events through the single existing inbox/route/automation pipeline.
   - Unattended/scheduled App event wakeups will be gated by a verified Chariox developer subscription/attestation (using the existing `signatures/reviews/` slot) at Stage 2 distribution; local Dev Mode remains unrestricted for testing.
4. **Brokered In-App Agents (`capabilities.harnesses`):**
   - Supports AI-native Apps that own their own chat/orchestrator UX, transcripts, blobs, and flow control (e.g., Magic Patterns, T3 Code).
   - These are **App agents**, not Chariox Rooms/agents.
   - Instead of copying raw provider credentials or CLIs into the App sandbox, **the kernel brokers official provider harness runs** (`claude`, `codex`, etc.) using the user's connected provider accounts.
   - Access is scoped either to the App's private `data`/`tmp` (sandboxed in-app AI) or to **user-approved directories** (`FILES-FOLDER-01`) under OS containment (coding orchestrators).
   - The kernel stays lean: it enforces directory containment and terminates brokered provider processes on App close, uninstall, or generation swap/revocation (no kernel-side token/billing accounting).
5. **OS-integrated App UI, Agent Pane layouts, deep links, and Web Dev Mode:**
   - TUI is discontinued (2026-12-01): old `AV5` (TUI native App view) is dropped, and **`RUNTIME-V1-DELETED` is unblocked immediately**.
   - Manifest declares `ui.windowMode: "single" | "multiple"` (alongside existing signed `displayName` and `icon`).
   - Apps customize the window footer through a **typed declarative bridge API** rendered by Chariox chrome (no untrusted App HTML in trusted chrome).
   - Apps request **Chariox-owned Agent Pane layouts** (`left`, `right`, Gmail-style bottom-right `floating` drawer toggleable from the footer, `inline-prompt` bar) — always rendered outside the opaque iframe so App code never reads transcripts or answers approvals.
   - **Rich App deep links** in the Agent Pane (`chariox-app://<app-id>/<route>` + manifest external URL matchers such as GitHub PR URLs) render as icon + title chips that open/focus the App window and dispatch `navigate(route)`.
   - First-class **Web/Desktop Developer Mode** built over existing kernel `BeginAppDevPush` / `GetAppDevPush` / `app_dev_push`, with push-based instant hot-reload.
6. **Third-party App separation:**
   - Real Apps must live outside `chariox` and `chariox-cloud` as standalone repositories under `charioxai`.
   - Product Apps under `chariox/examples/apps/` are extracted to dedicated private repositories and removed from `chariox`, leaving only minimal synthetic contract/unit fixtures in-repo.

---

## 2. Current Baseline (Verified on L15 `main`)

### Already landed
- **Packaging & contracts:** `packages/app-package` (`chariox.app.v2`, Ed25519, RFC 8785, canonical USTAR, signed `displayName`/`icon`, `uiActions`, reserved `signatures/reviews/` slot), `packages/app-wit` (`1.0.0`, `1.1.0`), `packages/app-runtime` (broker, lifecycle, generations, release store, AOT cache, credentialed HTTP, event routing).
- **WASM worker & containment:** `packages/app-wasm-worker` (Wasmtime, Linux seccomp/Landlock, macOS Seatbelt, release-build gate lifted in `WasmRuntime::beside_kernel()`), SDKs (`app-sdk-{rust,c,cpp,js,tools}`).
- **Client-rendered view foundation:** `packages/app-view-host` (AV1 passed with the owner-authorized Chrome IPv6 route-probe exemption), Cloud vendored `apps/web/src/app-view-host`, kernel `ClientAppView` chunked signed delivery (AV2), and initial Web `AppViewWindow` (`apps/web/src/terminal-os/programs/app-view-window.tsx`).
- **Kernel Dev Mode backend:** Room-scoped `InstallationChannel::Dev`, auto-local dev identity, `BeginAppDevPush` / `GetAppDevPush`, and `app_dev_push` agent tool (`docs/APPS_DEV_PUSH.md`).

### Open debt carried from handover
| Item | Priority | Summary | Target Landing |
|---|---|---|---|
| Queue #604 / #725 / #801 | dev CI | OSS "App components / App contracts" CI red on PRs + 2 deferred workflow regression tests | **L17** |
| Queue #197 | P3 | GitHub install card shows bare `app_wasm_runtime` code instead of kernel repair guidance | **L17** |
| Queue #686 | P3 | Read-only Apps & agent safety audit (no code; shape in D135) | **L17** |
| Queue #803 | P2 | Full App inbox silently drops events with `LimitExceeded` (18k lines in reviewer logs) instead of backpressure/retry | **L18** |
| `RUNTIME-V1-DELETED` | Stage 1 | Legacy v1 / kernel-Chromium App Tab code still in kernel/controller/web (now unblocked by TUI retirement) | **L18** |
| `GHAPP-CHECKS-LOGS` | Fail | GitHub App checks list & failed-check log tail | **L19** |
| `FILES-OPEN-01` / `FILES-FOLDER-01` | Stage 1 | Drag-drop/open-with + kernel-brokered permanent approved folder grants | **L19** |
| `PORT-UNIVER-NO-PAGE-REGISTRATION` | Stage 1 | Univer backend-served Desktop route & recoverable workbook handoff (gates `RUNTIME-V1-DELETED`) | **L18** |
| `PORT-UNIVER-GOLDEN` | Stage 1 | Univer golden formula/sort/insert/delete parity corpus | **L19** |
| `AM-APP-ACK-RECONCILE` | Stage 1 | App ack reconciliation acceptance drill | **L20** |
| `PORT-SLACK-*` (6 cells) | Deferred | Slack App extracted & parked; not on Stage 1 critical path | Post-Stage 1 |

---

## 3. Standalone App Repositories & PoC Matrix

Real Apps are treated as third-party packages built solely against Chariox's published SDKs and `.cxapp` v2 contract. All eight repositories are created **private** under `charioxai`:

| Repository | Engine | Language | Stage 1 Role |
|---|---|---|---|
| `charioxai/chariox-app-todo` | `node` (V8) | TypeScript | Baseline SDK, Dev Mode, state/events, and hot-reload control App |
| `charioxai/chariox-app-github` | `node` (V8) | TypeScript | High-priority full App: PR list/detail/diff/checks, write/review/merge, event filtering/routing, ship flow, Agent Pane PR deep links |
| `charioxai/chariox-app-documents-node` | `node` (V8) | TypeScript | Node/V8 side of dual-runtime parity PoC + Agent Pane document deep links (`chariox-app://`) |
| `charioxai/chariox-app-documents-wasm` | `wasm` | Rust | WASM side of dual-runtime parity PoC (extracted from current `examples/apps/documents`) |
| `charioxai/chariox-app-excalidraw` | `wasm` | Rust + Web UI | Visual canvas reference App: backend scene operations, native client rendering, real agent diagram edits |
| `charioxai/chariox-app-univer` | `wasm` | Rust + Web UI | Office/spreadsheet reference App: golden formula parity (`PORT-UNIVER-GOLDEN`) + backend-served view (`PORT-UNIVER-NO-PAGE-REGISTRATION`) |
| `charioxai/chariox-app-agent-poc` | `node` (V8) | TypeScript | Reference App proving `capabilities.harnesses` in both sandboxed in-app AI (Magic Patterns style) and approved-folder orchestrator (T3 Code style) modes |
| `charioxai/chariox-app-slack` | `node` (V8) | TypeScript | Extracted from `examples/apps/slack` and **parked** (not gating Stage 1) |

In `chariox`, product Apps under `examples/apps/` (`todo`, `github`, `documents`, `excalidraw`, `univer`, `slack`) are removed once extracted to their standalone repos. The synthetic `campaign` fixture (`examples/apps/campaign/`) is migrated in the same extraction PR into `packages/app-package/tests/fixtures/campaign/`, updating the six compile-time `include_str!`/`include_bytes!` paths in `packages/app-package/tests/campaign_fixture.rs` and the moved campaign Node test/README path so `App contracts` stays buildable and green. Any other in-repo test or script references to `examples/apps/` (`packages/app-package/tests/developer.rs`, `packages/app-view-host/build-reference.mjs`, `apps/kernel/src/runtime/app_files_broker/tests/cancellation.rs`, and `scripts/oss-boundary-files.allow.json`) are updated to synthetic package fixtures or explicit external-checkout path inputs in the same change.

---

## 4. Technical Architecture Specifications

### 4.1 Contained Node.js LTS Worker (`runtime.engine: "node"`)
- **Manifest v2 (`chariox_app_package::v2`):**
  - `runtime` becomes a tagged union:
    - `{ engine: "wasm", component: "runtime/app.wasm" }` (requires `world`, feature `wasm-component`).
    - `{ engine: "node", entry: "runtime/index.mjs" }` (requires `brokerContract: "1.0.0" | "1.1.0"`, feature `node-v8`).
  - Both share the exact same signature subject, inventory verification, `displayName`, `icon`, `uiActions`, `idempotentTools`, `capabilities`, and `signatures/reviews/` slot.
- **Worker binary & wire protocol (`packages/app-node-worker`):**
  - Ships a small Rust supervisor wrapper alongside pinned Node LTS (or launches pinned Node LTS directly via the existing `worker_process` supervisor) speaking the exact `FD3` (`chariox_app_runtime::wire::Channel`) and `FD4` (`CXAWR001` / `CXAWGO01`) handshake.
  - Exposes the complete Chariox broker SDK surface matching `packages/app-wit` over `FD3`: base `1.0.0` (`registry`, `state`, `schedule`, `events`, `connections`, `files`, `http`, `log`, `host`, `validation`), additive `1.1.0` (`event-routing` and `workspace` — including `workspace.changes`, `workspace.commit`, and `workspace.push` with all kernel caller, approval, and granted-account checks intact), and new `harnesses`.
  - Runs at most 64 concurrent in-flight calls per installation with per-call deadlines, cancellation (`AbortSignal`), and clean restart on trap/OOM.
- **OS Containment (mandatory before guest code executes):**
  - **Linux:** `seccomp` + Landlock (read-only App release dir + read/write App private `data` and `tmp` only; **no** direct host `user_folder` mounts/preopens — all external folders stay brokered; no `execve`, no outbound sockets, no host FS) + cgroup v2 memory cap (closing the `PLATFORM_REVIEW` native-`Buffer` RSS gap).
  - **macOS:** Seatbelt profile (same path/socket/exec restrictions — App release dir + private `data`/`tmp` only) + RSS watchdog / `rlimit` enforcement so native `Buffer` allocations cannot bypass V8 heap caps.
- **Retirement of QuickJS-in-WASM:**
  - Once `todo` and `github` run on the Node worker, remove the QuickJS-in-WASM build toolchain (`wasm-rquickjs` pin/snapshot) and JS-in-WASM polyfills in the same cleanup PR. Keep `app-sdk-js` targeting Node/V8 cleanly.

### 4.2 Legacy v1 / Kernel-Chromium App Tab Deletion (`RUNTIME-V1-DELETED`)
With TUI discontinued, no client needs projected/streamed Chromium App Tabs:
- Delete kernel `runtime/browser_controller_app_view.rs`, `browser_controller_process/app_view_bridge.rs`, `state/app_view_host.rs`, `state/app_view_poll.rs`, `state/app_view_recovery.rs`, `state/user_app_view_browser.rs`, `state/user_app_view_restore.rs`, `UserAppViewHost::KernelBrowser`, and `ViewAgentCallKind` / CDP `controller_call` paths.
- **Protected action, Vault fill & Univer continuity:** Deleting `browser_controller_app_view.rs` and the old App Tab bridge removes browser-Tab `PrepareConfirmation`, live App Vault field fill/masking (`browser-app-secret-fill.browser-test.mjs`), and page-side Univer action/web-storage state. Gate this deletion on:
  1. Routing all `person_confirmed` actions through the backend `confirmationView` tool (`{rows: [{label, value}]}` per `docs/APPS_V2_CONTRACTS.md:219–245`) and the existing kernel-owned `app-confirm-*` card in trusted Desktop chrome, preserving `approval` interactions, `USE_APP_VIEW_INVOKE`, standing grants, and `/sudo`.
  2. Completing **AV6** (App Vault field-handle registration, owner-only fill delivery with submission, filling-agent actor attribution on App handlers, and kernel model-observation masking) on the production Chariox Desktop path.
  3. Shipping `chariox-app-univer`'s backend-served Desktop route (`PORT-UNIVER-NO-PAGE-REGISTRATION`) and recoverable workbook draft handoff without page-side action registration or old view web storage.
- Delete `slice-linux-docker/docker/browser-controller-apps*.mjs`, `browser-app-*.mjs`, and App Tab branches in `kernel-browser-host.mjs`.
- Keep all **website Browser** mirroring, display transport, Vault protection, and restore code untouched.
- Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (and `RELAY_PEER_PROTOCOL_VERSION` if peer packets change), run `pnpm protocol:generate` and `pnpm protocol:rehash`, and rerun the website Browser regression suite.

### 4.3 Client-Rendered Views, Supported Desktop Host, Window Chrome, Agent Pane Layouts & Deep Links
1. **Supported production client & browser containment boundary (AV1 gate, shipped in L18):**
   - AV1 (`docs/APP_VIEW_HOST_AV1.md:75–102`) proved zero unauthorized egress only with a **dedicated restricted Chromium process and fresh restricted profile** (`chromium-launch.mjs`: loopback-only resolver `MAP * ~NOTFOUND, EXCLUDE 127.0.0.1`, prediction/prefetch/DNS-prefetch/DoH/background-networking disabled); unrestricted ordinary browser tabs allowed App-triggered outbound TCP/DNS, and ordinary Web pages cannot enforce browser launch settings.
   - To ship client-rendered Apps alongside `RUNTIME-V1-DELETED` without splitting the renderer from hosted connectivity, **L18 ships the Chariox Desktop client** (`apps/desktop` / Electron-or-Chromium desktop shell) with a two-process trust split:
     - **Trusted local host process:** Owns the authenticated local kernel or hosted `wss://` relay connection, fetches/verifies signed App view bundles (`ClientAppView`), serves the built Web OS and `/assets/app-view-host/` strictly on `127.0.0.1:<ephemeral-port>` (exact Host/Origin validation, one-use launch handoff nonce, no CORS wildcard), and bridges App calls over its own hosted `wss://` connection.
     - **Dedicated restricted browser/renderer process:** Launched by the trusted host with the frozen AV1 flags and a fresh restricted profile (loopback-only resolver), rendering the Web OS and opaque `srcdoc` App iframes with zero non-loopback egress possible from the renderer.
   - **Fail closed on unenforced clients:** Ordinary unrestricted Web browser tabs (`https://...` outside Chariox Desktop) detect the absence of an enforced restricted host and keep App opening unavailable with plain guidance to open Apps in Chariox Desktop — never falling back to streamed Chromium App Tabs and never executing uncontained App views.
   - **Single-harness certification:** L18 and L20 run both the 36-attack AV1 egress drill and hosted `wss://` App-open acceptance through this exact Chariox Desktop production entry point.
2. **Backend-served state, pre-activation draft save & staged generation swap (AV3 / AV4 / AV6):**
   - Standardize `view_snapshot`, `view_changes`, and `view_changed` event delivery so human clients and agents share one transactional backend state (works with zero open windows).
   - Split generation replacement (both dev push and release update) into **pre-activation draft save** followed by **post-commit staged swap** so editors and canvases with non-form state never miss their save window:
     - **Pre-quiescence safe point, admission hold & hard edit fence (BEFORE installer quiescence and migration snapshot):** Before the installer enters quiescence, pauses managed-state writers, or takes its migration snapshot (`packages/app-runtime/src/installation.rs:397–406`, `managed_state/store.rs:29–46`), the kernel enters `PreparingUpdate`, **immediately closes new old-generation `ClientAppView.Open` admission** (holding any new open requests at the prepare/commit barrier until the update commits onto the new generation or aborts back to the old generation, so no new editable old-generation view can slip past the participant snapshot), and sends `AppViewPrepareUpdate { view_id, generation, next_generation, deadline_ms }` to all admitted open views. On receiving `AppViewPrepareUpdate`, the trusted host **engages a hard local edit fence *before* invoking final draft serialization and persistence**: editable inputs and non-form editor mutations in the old frame are frozen immediately, and any further user input is held/queued in the trusted host (never mutating the old frame out from under an in-flight save). With the frame frozen at that exact revision, the host runs the view's bounded `chariox.view.beforeUpdate` handlers (up to 8 handlers, 5 s hard deadline per `docs/APPS_V2_CONTRACTS.md:189–196`) while old-generation backend draft-save calls are still admitted, and captures final unsubmitted `<form>` values + handler-returned client draft payload (bounded, excluding Vault-filled secret values) tagged with a unique `handoff_id` into trusted-host recovery memory. Only **after** every open view completes `PreparingUpdate` does the installer quiesce writers, take the migration snapshot (capturing all saved drafts), and run migrations — admitting **zero** old-generation draft writes between the migration snapshot and commit/abort. Because old-generation view admission closes before preparing, all backend draft saves finish before the migration snapshot, and the fence stays held through commit or abort, this eliminates new-window admission races, post-quiescence write refusals, in-flight `beforeUpdate` workbook-edit races, and post-`prepareReady` hosted-WSS RTT races.
     - **Failed/timed-out handoff or migration recovery & abort-time input drain (same rule for release updates and dev pushes):** If a `beforeUpdate` handler errors or exceeds the 5 s deadline without completing its backend draft save or returning a valid handoff payload, the kernel **holds activation for both release updates and dev pushes** until a retry produces a recoverable draft or the user explicitly chooses to discard it. If a schema migration or health check fails after the snapshot, the installer restores the pre-commit snapshot (preserving the saved old draft intact) and aborts activation. On **any abort or hold**, the kernel **immediately releases held `ClientAppView.Open` admission for the still-active generation** so no open request can deadlock on client replay, while the trusted host keeps its **local edit fence held**: if the mounted frame already runs the active generation, the host drains every fenced/queued user input sequentially into it via `handoffApplied { handoff_id, draft_restored, applied_through_seq }`; if the mounted frame is an older inert generation (e.g., `A → B` committed, then `B → C` held `B`'s open and aborted), the host opens or finishes staging the active generation (`B`) under the held edit fence, restores any retained draft, drains queued edits into `B` via `handoffApplied { handoff_id, draft_restored, applied_through_seq }`, and swaps frames synchronously. In both cases, the host retains its recovery copy until BOTH `draft_restored === true` (confirming any captured draft was restored or preserved in the active frame) AND `applied_through_seq === latest_queued_seq` (offering trusted-chrome recovery if the active view cannot open, restore the draft, or apply queued edits), and releases the local edit fence only after both conditions hold. No dev push or release update may commit over an unsaved non-form draft that was neither persisted nor captured, nor drop or strand edits typed during a fenced migration abort.
     - **Post-commit staged swap, host-paced single-input / single-step replay with stable target identity, `draft_snapshot` checkpointing & superseding-update carry-forward:** After commit, the kernel fences old-generation mutation ports and emits `AppViewGenerationChanged`. `AppViewWindow` / `app-view-session.ts` keeps the prior view visible but inert while verifying and staging the new bundle + snapshot, and retains the `handoff_id`-tagged recovery checkpoint `(base_draft, checkpoint_seq)` (initialized to `A`'s captured draft and `checkpoint_seq = -1`) plus fenced/queued user inputs — each assigned a monotonically increasing input sequence number `seq` (`0, 1, 2, ...`) — in trusted-host recovery memory across transient relay/bundle-transfer failures, reconnects, iframe append (`host.mjs`), and asynchronous restoration. Handoff delivery is **strictly host-paced, one input at a time and one backend call at a time**:
       1. The trusted host first delivers only `base_draft` and awaits `handoffApplied { handoff_id, draft_restored: true, applied_through_seq: checkpoint_seq, draft_snapshot }` before dispatching any queued input.
       2. The trusted host then dispatches **only the single next input `seq = checkpoint_seq + 1`** (never sending `seq + 1` until `seq`'s `handoffApplied` has been received and recorded by the host). Within that input, each backend call derives a two-part deterministic operation ID (`handoff:<handoff_id>:<seq>:<step>`, `step = 0, 1, 2, ...`) bound to its exact method and input digest (`spikes/wasm/APPS_V2_PLAN.md:289–296`), runs strictly serially (`1` backend call in flight at a time), persists an explicit **immutable resolved intent** in trusted-host memory before step `0` (with follow-up steps addressing entities by **stable target identity** such as a durable `row_id` returned in `settled_steps[0].result`, never a bare shifting positional index, or carrying a **backend-checked state precondition**), captures the frame's current bounded `draft_snapshot` (excluding Vault-filled values) together with its exact local continuation position `draft_local_step = step` (`before_step(step)`, reflecting all local effects through step `step - 1`'s result plus any pre-step-`step` local edit) into trusted-host `(in_flight_draft_snapshot, draft_local_step)` **before submitting each step `step = 0, 1, ...`**, and records `settled_steps[step] = { step, method, input, result }` on commit.
       3. Only after all steps of input `seq` finish does the replacement send `handoffApplied { handoff_id, draft_restored: true, applied_through_seq: seq, draft_snapshot }` (carrying the updated bounded client draft excluding Vault-filled values); the host atomically records `(base_draft = draft_snapshot, checkpoint_seq = seq)` and clears `in_flight_draft_snapshot`, `draft_local_step`, and `settled_steps` **before** releasing input `seq + 1`.
       4. If additional user inputs were queued with `seq > checkpoint_seq` while an acknowledgement was in flight, the host retains them and dispatches them one by one. Only when **both** `draft_restored === true` AND `checkpoint_seq === latest_queued_seq` (no undispatched inputs remain) does the trusted host synchronously swap frames, route live input to the newly active replacement, release the edit fence, and clear its recovery copy — with zero blank frames and zero gap between acknowledgement and activation.
       5. Because the host never releases input `checkpoint_seq + 2` until input `checkpoint_seq + 1`'s checkpoint is recorded, a superseding update (`B → C`) can encounter **at most one in-flight input (`seq = checkpoint_seq + 1`) and at most one in-flight head call `(seq, step)`** against `B` (and if `B` was superseded while `seq = 0`'s acknowledgement was delayed at the host, input `1` was never released to `B` at all). The host drops `B`, resolves that single possible head call via `GetAppViewOperation` against `B`'s retained durable receipts (≥24 h retention across generations), records its settled result if committed (or surfaces trusted-chrome recovery rather than blindly duplicating if `unknown`/`expired`), and carries the latest checkpoint `base_draft` (plus `in_flight_draft_snapshot`, `draft_local_step`, the preserved resolved intent, and `settled_steps` for `checkpoint_seq + 1`), along with all remaining inputs `seq > checkpoint_seq`, into `C`. Because `(in_flight_draft_snapshot, draft_local_step = k)` is recorded before step `k` submits, `settled_count = settled_steps.length` is always either `k` or `k + 1`: when `C` opens (even after a migration shifting row positions ahead of `B`'s inserted row), `C` restores `in_flight_draft_snapshot ?? base_draft`; if `settled_count === k` (the draft already contains every local effect up through `before_step(k)` and step `k` did not commit), `C` does **not** re-apply step `k - 1`'s local effect and executes backend step `k` directly; if `settled_count === k + 1` (step `k` committed on `B` before `before_step(k + 1)` was recorded), `C` applies **only** step `k`'s local post-step continuation from `settled_steps[k].result` without re-executing step `k` on the backend, then records `before_step(k + 1)` and resumes backend step `k + 1` using stable target identities and checked state preconditions (retaining the edit in recovery without overwriting a neighbor row if the target cannot be resolved or the precondition fails), and continues host-paced single-input replay through `latest_queued_seq`. On any terminal open, mount, draft-restoration, or apply failure before swap, the host retains the checkpoint/in-flight draft and unapplied queued inputs and surfaces a trusted-chrome recovery action (retry, copy/export excluding Vault-filled values, or explicitly discard).
   - Complete `AV6` (App Vault field-handle registration, owner-only value delivery, and kernel model-observation masking).
3. **Window mode & declarative footer:**
   - Add `ui.windowMode: "single" | "multiple"` (default `"single"`) to `ManifestV2`. The Web Desktop OS launcher focuses an existing window for `"single"` or spawns a new window instance for `"multiple"`.
   - Add a typed footer message on the `MessagePort` bridge (`setFooter({ items })`, `onFooterAction(id)`): structured buttons, toggles, icons, and short status chips rendered natively in the window footer using Chariox's design system (`--ui-text` / `--ui-text-small`). No App HTML enters trusted chrome.
4. **Chariox-owned Agent Pane layouts:**
   - Extend manifest `ui.agentPane` + bridge layout request with four trusted-chrome presets:
     - `right` / `left` (docked column inside the App window shell)
     - `floating` (Gmail-compose-style collapsible bottom-right drawer, toggled from a footer button)
     - `inline-prompt` (trusted Chariox prompt bar docked at the bottom of the App window)
     - `hidden` (user can always reveal/override)
   - Trusted chrome always renders outside the opaque `srcdoc` iframe; App JS can never read conversation transcripts, inject prompts, or answer approvals.
5. **Rich App deep links in the Agent Pane:**
   - Manifest `ui.links`: declares supported `chariox-app://<app-id>/<route>` patterns and optional external URL matchers (e.g., `https://github.com/{owner}/{repo}/pull/{number}`).
   - Agent tools and agent markdown output emit canonical `chariox-app://` links (or matching external URLs).
   - The Agent Pane transcript renderer replaces matching links for installed Apps with a styled inline chip showing the App's signed icon + display title.
   - Clicking a chip focuses/opens the App window (respecting `windowMode`) and delivers `navigate({ route, params })` over the `MessagePort` bridge.

### 4.4 Web/Desktop Developer Mode
Build on the already-landed kernel `BeginAppDevPush` / `GetAppDevPush` / `app_dev_push` and remote dev-upload flow (`docs/APPS_DEV_PUSH.md:8–19`):
- Chariox Desktop **App Developer** panel/window (using `useResource` / `useAction`, honoring UI Rules 1–7):
  - **Local AND hosted/remote kernel support:** For a same-machine local kernel, the Desktop host can pass the local path to `BeginAppDevPush`; for **hosted/remote kernels**, the Desktop trusted local host runs the existing client-side folder watcher, `dev-pack`, package upload, and `dev_push` installer flow over the authenticated `wss://` connection so developer folders living only on the developer's machine update the remote Room's dev installation without needing host-side file sync.
  - Toggle Dev Mode on/off for the active Room, show live build status, compiler/manifest errors, and active dev generation.
  - Instant hot-reload in open `AppViewWindow` on commit (for Node/TS apps, skip WASM/AOT steps for sub-second reloads).
  - **"As the agent sees it" inspector:** displays signed backend actions, redacted `view_snapshot`, change cursor, and recent emitted events.
  - One-action **Register locally** (promotes source revision with real publisher key through `BeginAppInstall` / `BeginAppUpdate`).

### 4.5 Folder Grants, Brokered In-App Harnesses & Scheduled Events
1. **Files & Folders (`FILES-OPEN-01`, `FILES-FOLDER-01`):**
   - `FILES-OPEN-01`: Drag-drop onto an App window and Open-With feed the existing pick/grant/import path (`docs/APP_EXTERNAL_FILES.md:3–25`).
   - `FILES-FOLDER-01` (**strictly brokered for App workers**): Permanent `user_folder` grants in manifest `capabilities.externalFiles`, owner-only grant/list/revoke (never agent-granted). Following `docs/APP_EXTERNAL_FILES.md:27–73`:
     - **App workers (both Node and WASM) receive ZERO direct host folder paths, mounts, or Landlock/Seatbelt preopens.** Host paths remain private kernel state, never returned to App SDK results, events, or traces.
     - Every App worker folder list/read/write routes exclusively through the **kernel files broker** using the opaque `grant_id`, checking active signer, release, generation, capability, and grant at admission and publication; resolving relative components from held `dirfd`s with no-follow semantics; verifying pinned root `(device, inode, stable_identity)` on every call; enforcing `read_only` vs. `read_write` mode; and enforcing concurrency, rate, entry, file-size, and cumulative write quotas plus single ordered publication/revocation boundaries.
   - **Native-path binding for brokered coding harnesses (`capabilities.harnesses` with `scope: "approved_folders"`):**
     - Because official provider CLIs (`claude`, `codex`) require native filesystem paths to operate on a workspace, the kernel — never the App worker — resolves the opaque `grant_id` to its verified directory object `(device, inode, stable_identity)` and access mode (`read_only` vs. `read_write`) immediately before launching the harness.
     - On Linux, the kernel bind-mounts that verified directory object into the harness's isolated mount namespace + Landlock profile (with read-only or read-write flags matching the grant), binding the harness to the exact filesystem object even if the host path is later renamed or replaced.
     - On macOS, Seatbelt subpath rules match resolved paths at operation time and therefore do not pin directory identity across a live rename/replacement (`docs/APP_EXTERNAL_FILES.md:52–66`). Enabling `approved_folders` harnesses on macOS therefore requires an **object-bound workspace mechanism** — either a kernel-owned loopback/virtual filesystem mount backed by the held directory descriptor with per-operation `(device, inode, stable_identity)` verification, or a Seatbelt-confined private harness workspace synchronized exclusively through the kernel files broker's held-`dirfd` + verified-identity publication boundary — and must **fail closed** on macOS until a live rename-and-replace negative test passes. The App worker itself never receives the raw host path or direct OS access.
   - **Effective live revocation & pre-exec launch barrier:** Serialize `user_folder` grant revocation with brokered harness execution release under one per-grant lock/state machine: every harness launch registers a pending launch slot under the grant *before* resolving/binding the directory object and spawns its contained launcher stopped at a kernel-held pre-`exec` barrier (before `execve` into the provider CLI). The kernel then re-acquires the per-grant lock: only if the grant is still `Active` does it register the PID as active and release the pre-`exec` barrier to execute the provider CLI; if the grant has entered `Revoking`/`Revoked`, the barrier aborts so the launcher exits without ever executing the provider CLI or touching the workspace. Owner revocation transitions the grant to `Revoking` under that same lock (immediately refusing subsequent App worker broker calls and cancelling pre-publication writes), aborts/waits for every pending launch slot, and terminates every active brokered provider harness *before* acknowledging revocation — guaranteeing zero workspace side effects when revocation wins and full teardown before acknowledgement.
2. **Brokered In-App Provider Harnesses (`capabilities.harnesses`):**
   - Manifest declares `capabilities.harnesses: { scope: "app_data" | "approved_folders", providers?: [...] }`, approved once by the owner at install (binding which connected provider account the App may use).
   - Broker API over `FD3`: `harness.startRun`, `harness.sendPrompt`, `harness.streamEvents`, `harness.cancelRun`, with optional App-provided MCP/tool definitions.
   - **Execution & containment:** The kernel spawns the official provider CLI/harness (Runtime Rule 2 — no provider SDKs, no raw credentials copied to App code), confined via OS containment strictly to either the App's private `data`/`tmp` (`app_data`, Magic Patterns style) or the verified `user_folder` directory objects with their granted access mode (`approved_folders`, T3 Code style).
   - **Lifecycle:** The kernel tracks all brokered harness PIDs per installation/view/generation and terminates them immediately on App close, uninstall, folder-grant revocation, or generation swap. No kernel-side quota/billing accounting.
3. **Scheduled & Filtered App Events (preserving standalone Event Generators):**
   - Apps filter incoming generator events (`capabilities.eventRouting`) and declare optional scheduled wakes (`capabilities.schedules`, firing `deliver-wake`) to emit domain events to user-registered agents/workflows.
   - Standalone `chariox-aegs-*` + `chariox-aeds` subscriptions continue to operate completely independently without any App installed.
   - Reserve the Stage 2 attestation check (`chariox.developer-entitlement.v1` inside `signatures/reviews/`) in the activation verifier for unattended/scheduled event wakeups; enforce in Stage 2 while keeping Dev Mode always allowed.

---

## 5. Landing-Phase Schedule (L17 → L20)

All heavy Rust/Cargo builds, tests, clippy gates, and `pnpm protocol:rehash` runs offload to temporary `boat.dev` baremetal sandboxes via the `boat-dev-builds` skill (never stalling the local Mac). Each phase ships as small, independently reviewed PRs across `chariox` and `chariox-cloud`.

### L17 — Target: 2026-12-02 (Prep, Extraction & CI Green alongside Core Orchestration)
*Core orchestration owns L17 priority; Apps v2 lands only non-intrusive prep, repo extraction, and CI/doc fixes.*
1. **Plan PR reviewed & merged:** `docs/APPS_V2_STAGE1_COMPLETION_PLAN.md` (this document).
2. **Standalone App repo extraction:**
   - Create the 8 private repos under `charioxai` (`chariox-app-{todo,github,documents-node,documents-wasm,excalidraw,univer,agent-poc,slack}`).
   - Migrate existing `examples/apps/*` product Apps into their respective repos with standalone build/pack scripts.
   - Move `examples/apps/campaign/` to `packages/app-package/tests/fixtures/campaign/` (updating `packages/app-package/tests/campaign_fixture.rs`'s six `include_str!`/`include_bytes!` paths and the moved campaign Node test/README path) and update any remaining test/script paths referencing `examples/apps/` so `App contracts` stays buildable.
   - Remove the migrated product Apps from `chariox/examples/apps/`.
3. **CI & low-risk queue fixes:**
   - **#604 / #725 / #801:** Repair OSS "App components / App contracts" workflow so it passes reliably on `main`, and add the two deferred workflow regression tests.
   - **#197 (P3):** Display the kernel's plain repair guidance on the install card instead of bare `app_wasm_runtime`.
   - **#686 (P3):** Deliver the read-only Apps & agent safety audit note.

**L17 Exit Gate:** Plan merged, all 8 App repos exist and build standalone, `examples/apps/` product code removed, App CI green on `main`, #197 and #686 closed.

---

### L18 — Target: Fri 2026-12-04 – Sun 2026-12-06 (Dual Runtime, v1 Deletion, Inbox Reliability & Core Views)
1. **#803 (P2) App inbox overflow & backpressure:**
   - Replace silent `LimitExceeded` drops with explicit overflow visibility, backpressure/retry signaling, and drain-then-redeliver-once verification test.
2. **Contained Node.js LTS v2 worker (`runtime.engine: "node"`):**
   - Extend `chariox-app-package` v2 manifest/verifier + canonical test vectors for `engine: "node"`.
   - Implement `packages/app-node-worker` on `FD3`/`FD4` with Linux `seccomp`/Landlock/cgroup + macOS Seatbelt/RSS-watchdog containment and hostile containment corpus.
   - Update `app-sdk-js` for native Node LTS; retire QuickJS-in-WASM toolchain once TS PoCs pass.
3. **Prerequisites & deletion of v1 / kernel-Chromium App Tab runtime (`RUNTIME-V1-DELETED`):**
   - Gate deletion on:
     - Routing all `person_confirmed` actions through the backend `confirmationView` tool and existing kernel-owned `app-confirm-*` card in trusted Desktop chrome (`docs/APPS_V2_CONTRACTS.md:219–245`), preserving standing grants and `/sudo`.
     - Completing **AV6** (App Vault field-handle fill, submission with filling-agent handler attribution, and kernel model-observation masking) on the production Chariox Desktop path.
     - Moving `chariox-app-univer` onto its backend-served Desktop route (`PORT-UNIVER-NO-PAGE-REGISTRATION`) with recoverable workbook draft handoff (no page-side action registration or old view web storage).
   - Remove legacy App Tab host/bridge/controller/restore code in `chariox` and `chariox-cloud`, bump protocol versions, rehash snapshots, and pass the website Browser regression suite.
4. **Supported Chariox Desktop client, draft preservation & OS chrome (AV3 + AV4 + AV6):**
   - Ship the **Chariox Desktop client** (trusted local host process owning the authenticated local/hosted `wss://` connection and serving the built Web OS + `/assets/app-view-host/` on authenticated `127.0.0.1` to a dedicated AV1-restricted Chromium/Electron renderer with a fresh restricted profile and loopback-only resolver); make ordinary unrestricted browser tabs fail closed on App open.
   - Repeat the full 36-attack AV1 egress drill and hosted `wss://` App-open checks through the Chariox Desktop production entry point on the paired OSS + Cloud candidate heads.
   - Complete backend `view_snapshot` / `view_changes` / `view_changed` stream in kernel + both workers.
   - Implement pre-quiescence `AppViewPrepareUpdate` safe-point draft saves (running *before* installer quiescence and the migration snapshot with zero old-generation draft writes admitted after snapshot, closing new old-generation `ClientAppView.Open` admission at the prepare/commit barrier, engaging the hard trusted-host edit fence *before* running bounded 5 s `chariox.view.beforeUpdate` final serialization/persistence, holding that fence through kernel commit or abort, holding activation on error/timeout for both release updates and dev pushes until a recoverable draft is saved or explicitly discarded, and on any abort/hold immediately releasing held `ClientAppView.Open` admission for the active generation so the host can either drain directly into the already-live active frame or finish opening/staging the committed generation under the held fence and confirm `draft_restored === true && checkpoint_seq === latest_queued_seq` before releasing the edit fence) plus post-commit staged replacement in `AppViewWindow` / `app-view-session.ts` using host-paced single-input (`seq = checkpoint_seq + 1`) and single-call (`1` in flight) replay: first restoring `base_draft`, then dispatching only one queued input at a time and recording `(base_draft = draft_snapshot, checkpoint_seq = seq)` from `handoffApplied` *before* releasing input `seq + 1`, capturing each multi-call input's immutable resolved intent before step `0` (with stable target identities or checked state preconditions) and capturing `(in_flight_draft_snapshot, draft_local_step = step)` before each backend step so superseding updates apply only missing local post-step continuations without duplicating local canvas/form edits, assigning two-part stable `handoff:<handoff_id>:<seq>:<step>` operation IDs, reconciling the single possible in-flight head call via `GetAppViewOperation` on superseding updates (`A → B → C`), requiring BOTH `draft_restored === true` AND `checkpoint_seq === latest_queued_seq` before synchronous swap and cleanup, and exposing trusted-chrome retry/copy/export recovery on terminal mount/restore/apply failure with zero blank frames.
   - Implement `ui.windowMode` (`single` / `multiple`), declarative footer API over `MessagePort`, and Chariox-owned Agent Pane layout presets (`left`, `right`, Gmail-style `floating` drawer, `inline-prompt`).
5. **Dual-runtime PoCs live on Chariox Desktop views:**
   - `chariox-app-todo` (Node), `chariox-app-documents-node` (Node), `chariox-app-documents-wasm` (Rust WASM), `chariox-app-excalidraw` (Rust WASM), and `chariox-app-univer` (Rust WASM — Desktop route, workbook open/edit/save/reopen and recoverable draft handoff).

**L18 Exit Gate:** Node + WASM workers both pass hostile containment on Linux & macOS; zero v1 App Tab symbols remain (`git grep` zero) with website Browser green; #803 fixed; protected `person_confirmed` actions pass from Chariox Desktop with a real agent via backend `confirmationView` (Confirm runs once, Cancel runs nothing, stale-generation refused, and zero extra prompts under an applicable standing grant or `/sudo`); AV6 Vault field fill + submission with filling-agent handler attribution and model-observation masking passes from Chariox Desktop with a real agent; the Chariox Desktop production entry point passes both the 36-attack AV1 egress drill and hosted `wss://` App-open checks on paired heads while ordinary browser tabs fail closed; both a typed unsubmitted `<form>` field and an unsaved non-form editor/canvas draft survive dev push and release update, a schema-changing release drill saves a non-form draft before quiescence/snapshot and proves both the migrated draft on success and — when an edit is typed while the fence is held during a forced migration failure — that both the intact old draft and the fenced typed edit drain into and appear exactly once in the live old view on abort, opening a second window while the first window's draft save is in flight holds the new window until commit/abort without accepting orphaned old-generation edits, an edit attempted on a non-form workbook while its own `beforeUpdate` save is in flight (before `prepareReady`) and an edit attempted after `prepareReady` is already at the kernel (with delayed invalidation over hosted WSS and a second window delaying prepare) both survive without loss, post-commit recovery drills verify interrupted bundle delivery, failure *after* mount/receipt using an unsaved draft with an **empty** input queue where asynchronous draft restoration fails (verifying `draft_restored === true` blocks premature cleanup and preserves the draft for retry/export), queueing two distinct edits with interruption *after* the first commits (verifying distinct `handoff:<handoff_id>:<seq>:<step>` operation IDs apply both exactly once on retry), delaying `handoffApplied` while queueing another edit in that interval (verifying `applied_through_seq` retains and delivers the trailing edit exactly once), two successive updates (`A → B → C`) covering (i) an unresolved earlier mutation while a second edit is queued, (ii) superseding *between* two state-dependent backend mutations produced by one queued input that modifies a local draft before step `0` and appends a canvas marker from step `0`'s result before step `1`, tested on **both sides** of the `before_step(1)` local checkpoint and with `C`'s migration shifting the inserted row ahead (verifying `C` restores `in_flight_draft_snapshot`, applies step `0`'s canvas marker exactly once — never zero or twice — resumes step `1` against the intended row via stable target identity leaving its neighbor untouched or retains the edit in recovery on precondition failure, and runs each backend effect once), (iii) superseding `B` *after* `B` acknowledges a local-only form edit via `handoffApplied` (`draft_snapshot`) but *before* draining trailing input (verifying `C` restores both the local-only edit and the trailing edit exactly once), (iv) delaying host processing of input `0`'s `handoffApplied` while input `1` (a backend mutation) is queued and superseding `B → C` (verifying host-paced dispatch holds input `1` until input `0`'s checkpoint is recorded so `C` restores the local draft and applies input `1`'s mutation exactly once), and (v) aborting `C` while `B`'s `ClientAppView.Open` is held behind `C`'s prepare barrier (verifying `B`'s open releases immediately on abort, `B` stages under the held fence, and both draft restoration and all queued edits apply exactly once), and trusted-chrome recovery on terminal mount/restore/apply failure, and a timeout drill with a non-form editor whose `beforeUpdate` handler produces neither a backend save nor handoff data holds activation on both dev push and release update until retry or explicit discard; `todo`, both `documents` variants, `excalidraw`, and a real `univer` workbook (open, edit, save, reload/handoff, reopen) run end-to-end through Chariox Desktop over hosted `wss://` with custom footer and Agent Pane drawer.

---

### L19 — Target: Week of 2026-12-07 (Deep Links, Web Dev Mode, Folders, In-App Harnesses, GitHub & Univer)
1. **Rich App deep links in Agent Pane:**
   - Manifest `ui.links` (`chariox-app://` + external URL matchers), styled icon+title chips in transcript renderer, click-to-open/focus + `navigate(route)` bridge delivery.
   - Proven live with `chariox-app-documents-{node,wasm}` (markdown doc links) and `chariox-app-github` (PR links).
2. **Web/Desktop Developer Mode UI (local & hosted/remote kernels):**
   - Desktop OS panel over `BeginAppDevPush` / `GetAppDevPush` / `app_dev_push` (local kernels) **and** the client-side folder watch + `dev-pack` + package upload + `dev_push` path (`docs/APPS_DEV_PUSH.md:8–19`) for **hosted/remote kernels** over `wss://`: folder attach, live build errors, instant hot-reload, backend "as the agent sees it" inspector, and local Register.
   - Drill editing a developer folder that exists **only on the developer's local machine** and verifying the hosted/remote kernel updates the Room's dev installation.
3. **Files & approved folders (`FILES-OPEN-01`, `FILES-FOLDER-01`):**
   - Drag-drop / open-with into App windows + owner-granted permanent `user_folder` access strictly through the kernel files broker for App workers (zero direct host paths/mounts in Node or WASM workers, honoring `docs/APP_EXTERNAL_FILES.md:36–73` traversal/symlink/dev-inode/quota/publication tests).
   - For brokered coding harnesses (`capabilities.harnesses` with `approved_folders`), bind the verified `(device, inode, stable_identity)` directory object and granted access mode (`read_only`/`read_write`) via Linux mount-namespace bind-mount + Landlock, and on macOS via an object-bound workspace mechanism (failing closed until a live rename-and-replace negative test passes on macOS proving a replacement directory at the original path receives zero authority).
   - Revocation serializes against harness execution release under one per-grant lock and pre-`exec` barrier (before `execve` into the provider CLI), immediately fencing the broker grant, aborting pending launch slots so they never execute, and terminating active brokered provider harnesses before acknowledging revocation; drill both live revocation with the App worker and brokered harness actively running and a paused-launch race drill (pausing after grant resolution and before pre-`exec` barrier release, then revoking) asserting zero workspace side effects alongside full process teardown before acknowledgement.
4. **Brokered In-App Harnesses (`capabilities.harnesses`) + `chariox-app-agent-poc`:**
   - Kernel-brokered official provider harness streaming runs (`app_data` and `approved_folders` scopes) + guaranteed process cleanup on App close/uninstall/swap.
   - `chariox-app-agent-poc` proves both an embedded chat canvas (Magic Patterns style) and a folder-scoped coding orchestrator (T3 Code style).
5. **Scheduled & filtered App events:**
   - App-scheduled wakes (`deliver-wake`) → filtered event emission into the kernel event-delivery pipeline + standalone Event Generator independence check (no App installed) + Stage 2 developer-entitlement hook reservation.
6. **GitHub (Node) & Univer golden corpus (WASM):**
   - `chariox-app-github`: port to Node v2 worker (including the `workspace` broker SDK surface for `workspace.changes` / `workspace.commit` / `workspace.push`), fix `GHAPP-CHECKS-LOGS`, verify PR list/detail/diff/checks, write/review/merge, event filtering/subscriptions, ship flow (including a real-agent `ship_changes` drill from a Room worktree), and Agent Pane PR deep links.
   - `chariox-app-univer`: complete full `PORT-UNIVER-GOLDEN` formula/sort/insert/delete parity certification (building on the L18 Desktop route).

**L19 Exit Gate:** Deep links, Desktop Developer Mode (including a remote/hosted-kernel drill editing a folder present only on the developer's machine via client-side watch + `dev-pack` + upload + `dev_push`), folder grants (with live + paused-launch zero-effect revocation drills and macOS rename/replace negative test), brokered in-app harnesses, scheduled/filtered events, `github` (including a real-agent `ship_changes` run from a Room worktree over the Node `workspace` broker), `univer` golden parity, and `agent-poc` all pass focused and real-path drills.

---

### L20 — Target: Week of 2026-12-14 (Stage 1 Live Acceptance, Hardening & Handoff to Stage 2)
*(Fold into late L19 if all L19 items finish ahead of schedule.)*
1. **Full Stage 1 acceptance sweep on exact paired OSS + Cloud heads:**
   - Run through the production **Chariox Desktop client** over hosted `wss://` relay at DPR1 (1920×1080, 1440×900) and DPR2 (plus fail-closed check on ordinary unrestricted browser tabs), real official provider agents, both macOS Apple Silicon and Ubuntu x86_64.
   - Dual-runtime parity proof: `chariox-app-documents-node` vs. `chariox-app-documents-wasm` produce identical user UX, deep links, agent tool behavior, and restart survival.
   - `AM-APP-ACK-RECONCILE`, `RUNTIME-AV-CELLS-STILL-PASS-DPR1/2`, and remaining non-blocked GitHub App cells.
   - Active/idle soak (reconnect without blank frames, managed shutdown idle fence MP-09, bounded queues/caches).
   - Full website Browser regression suite verification.
2. **Explicit disposition of external-account blocked cells:**
   - `GHAPP-AUTO-MERGE` (requires GitHub Pro), `GHAPP-APPROVE`/`REQUEST-CHANGES` (requires second GitHub identity / hosted CI credits), `GHAPP-GEN-LIVE-WEBHOOK` (staging gateway deploy), `GH-NOTIFICATIONS-LIVE` (sandbox repo auth) — either unblocked with owner credentials during L20 or explicitly recorded as external-environment blocked rather than mocked.
3. **Clean Stage 2 handoff:**
   - Stage 1 contracts frozen (`ManifestV2` with `node`/`wasm`, `ui.windowMode`, `ui.agentPane`, `ui.links`, `capabilities.harnesses`, `capabilities.externalFiles`, `capabilities.schedules`, reserved `signatures/reviews/` attestation slot).
   - Ready to begin Stage 2 (App Library, Developer Center, TUF updates, developer subscription gate).

---

## 6. Cross-Repo, Security & Review Guardrails

- **Protocol & OSS/Cloud boundary:** Every protocol shape change bumps `LOCAL_DAEMON_PROTOCOL_VERSION` (and `RELAY_PEER_PROTOCOL_VERSION` if peers change), updates `pnpm protocol:generate`, rehashes via `boat.dev` (`pnpm protocol:rehash`), and updates Cloud's `.github/chariox-revision` + web feature minimum only when required. Zero Cloud-only logic in OSS (`scripts/oss-boundary-guard.mjs`).
- **No legacy shims:** Delete old v1 App Tab paths and QuickJS-in-WASM in the same change sequence rather than carrying fallbacks (`no-legacy-read-paths`).
- **Security invariants (MP-11):**
  - App views execute only through the supported Chariox Desktop client enforcing the AV1 browser containment boundary (trusted local host owning hosted `wss://`, launching a dedicated restricted browser/renderer process + fresh restricted profile with loopback-only resolver, passing the full 36-attack egress matrix on paired heads); ordinary unrestricted browser tabs fail closed. Inside the enforced client, views run in opaque `srcdoc` iframes (`sandbox="allow-scripts"`, no `allow-same-origin`) with trusted chrome strictly outside the iframe.
  - Raw Vault values and provider credentials never enter App worker memory or model-visible outputs.
  - App workers (Node and WASM) get zero direct host `user_folder` paths/mounts and access approved folders exclusively through the kernel files broker (`docs/APP_EXTERNAL_FILES.md:36–73`). Brokered provider harnesses run strictly inside object-bound OS containment for verified `(device, inode, stable_identity)` directory objects and granted access mode (`app_data` or `approved_folders`, failing closed on macOS until the object-bound rename/replace test passes), gated by a per-grant pre-`exec` barrier serialized with revocation so a revoked launch never executes or touches the workspace and all affected harnesses terminate before revocation acknowledges.
- **UI rules (Cloud Web):** All App OS surfaces read kernel data only through `useResource` and mutate only through `useAction`; no debug/background error banners; popups without headers/close buttons; only `--ui-text` and `--ui-text-small` font sizes.
- **Verification discipline:** Every PR proves its change with fail-first tests and real-path drills; screenshots/logs/recordings stay under `~/.chariox/dev/<task>/` (never committed).
