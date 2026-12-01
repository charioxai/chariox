# Apps & Agent Safety Audit (Queue #686)

**Status:** Read-only code & contract audit (zero runtime code changes; baseline `origin/main` Landing 16 `b280e25cec`).
**Scope:** Verifies the current kernel enforcement boundaries between installed Apps, Chariox agents, Vault secrets, and human approval surfaces against owner policy (`AGENTS.md`, "Secrets and agents"; `docs/APPS_V2_CONTRACTS.md`; `docs/APPS_V2_STAGE1_COMPLETION_PLAN.md`).

---

## 1. On-Demand App Discovery & Exposure vs. Authority Boundaries

- **Design policy:** Once the owner installs an App (passkey-gated), any agent in the Room can discover and request that App on demand without a per-agent approval prompt, while tools remain hidden until requested to avoid context pollution.
- **Verified enforcement:**
  - `scripts/checks/agent-tools-on-demand.mjs` enforces on-demand tool loading at lint time so App tools are not eagerly injected into every agent prompt.
  - Install authority remains owner-only with passkey verification (`apps/kernel/src/runtime/app_install_control/requests.rs`).
  - External-provider account authorization remains owner-bound per installation (`GrantAppAccount`, `apps/kernel/src/runtime/app_http/`).
  - Process/WASM containment remains unconditional for all App workers (`packages/app-runtime/src/worker_process/`).

## 2. Gated Action Enforcement (`approval` & `person_confirmed`)

- **Risk:** An agent calling a backend App tool directly could attempt to bypass human confirmation cards (`person_confirmed`) or approval prompts (`approval`).
- **Verified enforcement:**
  - `apps/kernel/src/runtime/state/tool_dispatch/app/invocation.rs:19–50` (`needs_view_path` / `gated_backend_tool`) inspects the signed manifest's `uiActions` declarations and blocks direct backend invocation for every action declared `UiActionEffect::Approval` or `UiActionEffect::PersonConfirmed`, forcing execution through the kernel-owned view/confirmation interaction path (`USE_APP_VIEW_INVOKE`) with unit coverage at lines `52–90`.
  - Standing grants and `/sudo` remain kernel-evaluated rather than App-controlled.
- **Tracked Stage 1 follow-up (L18):** When `RUNTIME-V1-DELETED` removes the legacy kernel-Chromium App Tab bridge, `person_confirmed` actions must route through the backend `confirmationView` tool (`{rows: [{label, value}]}`) and kernel-owned `app-confirm-*` trusted Desktop chrome card before deletion (`docs/APPS_V2_STAGE1_COMPLETION_PLAN.md`, §4.2).

## 3. Vault Secret Boundary & Model-Observation Masking

- **Design policy (`AGENTS.md`, "Secrets and agents"):** Agents are benign and act for the user; the product guards one invariant — never hand a Vault value to the model on its own (keep Vault-filled fields masked in frames, accessibility, and DOM text seen by the model, and never echo Vault values in tool results, history, logs, or traces).
- **Verified enforcement:**
  - `apps/kernel/src/secret_redaction.rs:1–80` implements a linear, regex-free, non-backtracking redactor covering vendor token prefixes (`sk-ant-`, `sk-`, `ghp_`/`github_pat_`, `xox*`, `AKIA`/`ASIA`, `AIza`, Stripe keys, JWTs, PEM blocks, `Bearer`/`Authorization`, URL passwords, and secret-named keys) applied to App logs, wake summaries, and outside-caller event projections.
  - Credentialed App HTTP routes inject credentials solely inside the kernel HTTP broker (`packages/app-runtime/`), never handing raw Vault secrets to App workers or agents.
  - `scripts/checks/no-kernel-credential-fetch.mjs` enforces that no peer message carries or fetches credentials per launch, prompt, or tool call.
- **Tracked Stage 1 follow-up (L18):** Complete `AV6` (App Vault field-handle registration, owner-only fill delivery with submission, filling-agent actor attribution, and kernel model-observation masking) on the production Chariox Desktop path before deleting the legacy App Tab runtime.

## 4. App-to-Agent Authority Boundary

- **Design policy:** Apps must never directly prompt or spawn Chariox agents. Apps emit filtered or scheduled events into the kernel's event-delivery pipeline, where owner-configured subscriptions/workflows decide delivery.
- **Verified enforcement:**
  - External-agent local kernel access explicitly refuses requests originating from Apps (`docs/CHARIOX_KERNEL_ACCESS_PLAN.md`).
  - App outgoing events (`events.emit`) and wakes (`schedule.set`) traverse kernel-validated schemas and owner-configured automation bindings (`apps/kernel/src/runtime/state/app_inbox_runtime.rs`, `app_event_pump_runtime`).
- **Tracked Stage 1 follow-ups (L18–L19):**
  - **L18 (`#803`, P2):** Replace silent `LimitExceeded` App inbox drops with explicit backpressure/retry signaling and prove drain + redeliver-once.
  - **L19:** Brokered in-app harnesses (`capabilities.harnesses`) run official provider CLIs scoped strictly to `app_data` or owner-approved `approved_folders` (`FILES-FOLDER-01`) with per-grant pre-`exec` revocation barriers and guaranteed process termination on close/uninstall/revocation; App workers themselves never receive direct host paths or mounts.

## 5. Audit Conclusion

No unmitigated P0/P1 safety bypass was found in the current `origin/main` App/agent boundary. All four remaining Stage 1 hardening items (`#803` inbox backpressure, `AV6` Desktop Vault masking, backend `confirmationView` before v1 Tab deletion, and `FILES-FOLDER-01` / `capabilities.harnesses` containment + revocation) are scheduled with explicit live drills in `docs/APPS_V2_STAGE1_COMPLETION_PLAN.md` (L18–L19).
