# Apps & Agent Safety Audit (Queue #686)

**Status:** Read-only code & contract audit (zero runtime code changes; baseline `origin/main` Landing 16 `b280e25cec`).
**Scope:** Verifies the current kernel enforcement boundaries between installed Apps, Chariox agents, Vault secrets, and human approval surfaces against owner policy (`AGENTS.md`, "Secrets and agents"; `docs/APPS_V2_CONTRACTS.md`).

---

## 1. On-Demand App Discovery & Exposure vs. Authority Boundaries

- **Design policy:** Once the owner installs an App (through an authenticated owner approval decision), any agent in the Room can discover and request that App on demand without a per-agent approval prompt, while tools remain hidden until requested to avoid context pollution.
- **Verified enforcement:**
  - `scripts/checks/agent-tools-on-demand.mjs` enforces on-demand tool loading at lint time so App tools are not eagerly injected into every agent prompt.
  - Install authority is an authenticated owner decision: `apps/kernel/src/runtime/app_install_control/requests.rs:66–69` resolves the owner, `apps/kernel/src/runtime/app_install_control/pump.rs:39–48` creates the install approval interaction with a standard choice (`requires_passkey` defaults to `false` in `apps/kernel/src/session/runtime_interactions.rs:109–118`), and `apps/kernel/src/runtime/state/runtime_interaction_state.rs:365–377` registers that choice as supplied. (Note: passkey verification is not currently enforced on the install approval choice; requiring passkey proof for install approval would be a separate change.)
  - External-provider account authorization remains owner-bound per installation (`GrantAppAccount`, `apps/kernel/src/runtime/app_http/`).
  - Process/WASM containment remains unconditional for all App workers (`packages/app-runtime/src/worker_process/`).

## 2. Gated Action Enforcement (`approval` & `person_confirmed`)

- **Risk:** An agent calling a backend App tool directly could attempt to bypass human confirmation cards (`person_confirmed`) or approval prompts (`approval`).
- **Verified enforcement:**
  - `apps/kernel/src/runtime/state/tool_dispatch/app/invocation.rs:19–50` (`needs_view_path` / `gated_backend_tool`) inspects the signed manifest's `uiActions` declarations and blocks direct backend invocation for every action declared `UiActionEffect::Approval` or `UiActionEffect::PersonConfirmed`, forcing execution through the kernel-owned view/confirmation interaction path (`USE_APP_VIEW_INVOKE`) with unit coverage at lines `52–90`.
  - Backend-served `person_confirmed` previews are already implemented in the kernel: `apps/kernel/src/runtime/state/tool_dispatch/app/view_agent/backend.rs:127–142` calls the signed `confirmationView` tool for `ViewAgentCallKind::PrepareConfirmation`, and `apps/kernel/src/runtime/state/tool_dispatch/app/view_agent/confirmation.rs:155–200` validates the returned preview rows (`checked_preview`) and opens the kernel-owned `app-confirm-*` interaction card (`ask_person_to_confirm`) without needing a browser region.
  - Standing grants and `/sudo` remain kernel-evaluated rather than App-controlled.
- **Remaining migration & verification checks (before deleting the legacy App Tab path):**
  - Ensure every `person_confirmed` action still using the legacy page-region confirmation branch (`confirmation.rs:200–210`) migrates to the backend `confirmationView` tool path and is verified end-to-end on the Chariox Desktop client (`app-confirm-*` trusted chrome card, approval, decline, and turn-cancellation cleanup) before removing the legacy kernel-Chromium App Tab bridge.

## 3. Vault Secret Boundary & Model-Observation Masking

- **Design policy (`AGENTS.md`, "Secrets and agents"):** Agents are benign and act for the user; the product guards one invariant — never hand a Vault value to the model on its own (keep Vault-filled fields masked in frames, accessibility, and DOM text seen by the model, and never echo Vault values in tool results, history, logs, or traces).
- **Verified enforcement on the audited baseline:**
  - **Known-value scrubbing on App view answers and errors:** `apps/kernel/src/runtime/state/tool_dispatch/app/view_agent.rs:982–1025` (`view_call` / `scrub_answer`) scrubs every App view answer and App error message against the kernel's known-value secret registry (`apps/kernel/src/runtime/state/room_secret_observation.rs`, `room_secret_observations` for Room/Backend views and `kernel_browser_secret_observations` for User views), failing closed (`withheld`) if secret protection is unavailable.
  - **Vault fill, visual masking, and selection exclusion (legacy kernel-Chromium browser/App Tab path):** `apps/kernel/slice-linux-docker/docker/browser-controller-actions.mjs:455–515` (`fillSecret`) registers Vault fill identity before dispatch without altering native page appearance, while visual compositor and selection/draft surfaces exclude protected/Vault-filled fields (`apps/kernel/slice-linux-docker/docker/browser-controller-notes.mjs:9,35` for selection capture, `kernel-browser-mirror-observer.mjs:187–254`, `browser-app-drafts.mjs:10`; covered by `browser-controller-notes-vault.test.mjs` for selection capture and `kernel-browser-protected-display.test.mjs` / `kernel-browser-frames.browser-test.mjs` for pixel masking).
  - **Accessibility and page-text redaction (legacy kernel-Chromium browser/App Tab path):** `apps/kernel/slice-linux-docker/docker/browser-controller-snapshot.mjs:26–37,175–209` redacts protected Vault field values, accessibility text, and page text before compaction. `apps/kernel/slice-linux-docker/docker/browser-controller-snapshot.test.mjs:88–110` verifies this redaction using synthetic protection inputs (distinct from a live end-to-end Vault fill).
  - **Supplemental pattern redaction (not sufficient alone):** `apps/kernel/src/secret_redaction.rs:1–80` provides a linear, regex-free pattern redactor for App logs and diagnostics. As documented at `secret_redaction.rs:24–29`, it intentionally leaves bare high-entropy values (without a vendor prefix or secret-named key) untouched; therefore it supplements, and never replaces, the known-value observation registry above.
  - **Credentialed App HTTP broker:** `packages/app-runtime/` injects Vault-backed credentials solely inside the kernel HTTP broker without exposing raw credential bytes to App workers or agents, and `scripts/checks/no-kernel-credential-fetch.mjs` prevents peer messages from fetching or carrying credentials per launch, prompt, or tool call.
- **Verification status & remaining checks for model-bound frames, accessibility, and page text after Vault fill:**
  - **Legacy App Tab / kernel-Chromium path:** Implemented across pixel masking, selection exclusion, and snapshot accessibility/page-text redaction, with unit/browser regression tests cited above (noting `browser-controller-snapshot.test.mjs:88–110` exercises synthetic protection inputs rather than a live Vault fill).
  - **Self-contained client-view / Chariox Desktop path (NOT YET VERIFIED — required gate before deleting the legacy App Tab runtime):** End-to-end verification of `AV6` (App Vault field-handle registration, owner-only fill delivery with submission, filling-agent actor attribution, and proof that a bare high-entropy Vault value filled into an App view stays masked in model-bound frames, accessibility trees, DOM/page text reads, tool results, history, logs, and traces) remains open and must pass live on Chariox Desktop before removing legacy App Tabs.

## 4. App-to-Agent Authority Boundary

- **Design policy:** Apps must never directly prompt or spawn Chariox agents. Apps emit filtered or scheduled events into the kernel's event-delivery pipeline, where kernel-enforced subscriptions and workflow bindings decide delivery.
- **Verified enforcement:**
  - **Structural containment and versioned WIT admission worlds (not a request-time App-origin refusal check):** App backends execute inside contained worker processes (`packages/app-runtime/src/worker_process/`) with no ambient host filesystem or local socket access, and `packages/app-wit/` (`check_component`) admits only the versioned WIT worlds:
    - v1.0.0 App world (`packages/app-wit/wit/app.wit:197–218`): scoped host services (`registry`, `state`, `files`, `http`, `events`, `schedule`, `connections`, `host`, `log`, `validation`).
    - WASI 0.2 compatibility & migration restriction (`packages/app-wit/wit/admission.wit:3` and `21–28`): enumerated WASI 0.2 compatibility interfaces, how they compose into the App world, and the narrower migration admission world.
    - v1.1.0 App world (`packages/app-wit/wit/deps/app-1.1.0/package.wit:103–108`): extends admission with `event-routing` and `workspace`.
    Every admitted service is enforced by its scoped kernel broker, and none exposes local kernel access, agent spawning, or prompt dispatch. (The local kernel-access requester/router does not implement a separate request-time App-origin check; isolation rests on worker containment and these admitted WIT/broker boundaries.)
  - **Direction-separated event and wake authorities:**
    - Outgoing App events → workflows: `apps/kernel/src/runtime/state/app_event_pump_runtime.rs:209–220` (`queue_app_event`) admits workflow queue entries under the workflow transition lock (`apps/kernel/src/runtime/state/app_event_delivery_owned_state.rs:22–41,65–72`). Under the admitted v1.1 `event-routing` service (`apps/kernel/src/runtime/state/app_event_routing_runtime.rs:636–663,732–746`), binding a workflow requires a person or a person-approved invocation.
    - Outgoing App events → subscribed agents: `apps/kernel/src/runtime/state/app_event_pump_runtime.rs:65` routes agent notifications on a separate path, selecting agent-target receipts in `apps/kernel/src/runtime/state/agent_notification_app.rs:390–445` (both delivery paths are exercised together in `apps/kernel/src/runtime/state/app_event_path_tests/workflow_and_agent.rs:178–184`). Under `app_event_routing_runtime.rs:636–663,732–746`, an App can bind outgoing events to the invoking agent without a separate person approval, while background invocations cannot bind an agent.
    - App due wakes → owning App worker: `apps/kernel/src/runtime/state/app_wake_pump_runtime.rs:298–331` resolves the owning installation and invokes that App worker's own wake handler (never an agent or workflow directly).
    - Inbound external events → Apps: `apps/kernel/src/runtime/state/app_inbox_runtime.rs` governs inbound event delivery into installed Apps.
- **Remaining hardening checks (tracked separately):**
  - **App inbox backpressure (`#803`, P2):** Replace silent `LimitExceeded` App inbox drops with explicit backpressure/retry signaling and prove drain + redeliver-once under overflow.
  - **In-app harnesses & folder grants (when added):** Scope brokered official provider CLIs strictly to `app_data` or owner-approved folders with pre-`exec` revocation barriers and guaranteed process termination on close, uninstall, or revocation; App workers must never receive direct host paths or mounts.

## 5. Audit Conclusion

No unmitigated P0/P1 safety bypass was found in the audited `origin/main` (`b280e25cec`) App/agent enforcement boundary: on-demand tool loading, owner-authenticated install approval, `approval`/`person_confirmed` backend dispatch blocking, backend `confirmationView` preview cards, credentialed HTTP brokering, and known-value scrubbing of App answers (`view_agent.rs:982–1025`) are all enforced in code. The open verification and hardening items spelled out above — Desktop `AV6` Vault masking across model-bound frames/accessibility/page text, migrating remaining page-region `person_confirmed` flows to backend `confirmationView` on Desktop, `#803` inbox backpressure, and containment/revocation for any future in-app harness feature — remain explicit gates prior to removing legacy App Tabs or shipping those capabilities.
