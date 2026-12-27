// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  terminalRuntimeNoticeEntryRole,
  terminalRuntimeNoticeShouldRenderInAgentPane,
  terminalRuntimeNoticeText,
} from "./terminal-runtime-notice.js"
import { projectTerminalHistoryEntry } from "./terminal/history-output-records.js"
import { terminalOutputEntryShouldRenderInTurn } from "./terminal/terminal-output-render-policy.js"

test("row 2174: the page renders notices by the kernel's notice_kind field, not text patterns", () => {
  for (const notice of [
    "Queued prompt `p1` for agent `a` ended without running: Vault locked. Send it again once the Vault is unlocked.",
    "Deferred prompt for agent a: it is running sudo-bound work for its owner.",
    "Waiting for worker capacity on b3.",
    "A message from agent-1 is waiting for worker, which you stopped. It is delivered after your next prompt to worker, or once worker gets a new parent.",
    "Stopping the provider is taking longer than usual.",
    "Agent `a` lost its worker lease: revoked.",
    "No substitute is left for this turn.",
    'Account "Work" could not sign in and was removed. writer now uses the default Codex account.',
  ]) {
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(notice, "status"), true, notice)
    assert.equal(terminalRuntimeNoticeEntryRole("status"), "status")
    const projected = projectTerminalHistoryEntry(
      { entry_index: 7, entry: { kind: "notice", notice_kind: "status", session_id: "r", provider_run_id: "run", agent_id: "a", text: notice } },
      { fallbackAgentId: "a", mergeScope: "turn" },
    )
    assert.equal(projected.state, "projected", notice)
    if (projected.state === "projected") {
      assert.equal(projected.entry.role, "status")
      assert.equal(projected.entry.noticeKind, "status")
      assert.equal(terminalOutputEntryShouldRenderInTurn(projected.entry), true)
    }
  }

  const errorNotice = projectTerminalHistoryEntry(
    { entry_index: 8, entry: { kind: "notice", notice_kind: "error", session_id: "r", provider_run_id: "run", agent_id: "a", text: "Owner action failed for agent a: timeout." } },
    { fallbackAgentId: "a", mergeScope: "turn" },
  )
  assert.equal(errorNotice.state, "projected")
  if (errorNotice.state === "projected") {
    assert.equal(errorNotice.entry.role, "error")
    assert.equal(terminalOutputEntryShouldRenderInTurn(errorNotice.entry), true)
  }

  const internalNotice = projectTerminalHistoryEntry(
    { entry_index: 9, entry: { kind: "notice", notice_kind: "internal", session_id: "r", provider_run_id: "run", agent_id: "a", text: "Attachment `x` queued prompt `p` for agent `a`." } },
    { fallbackAgentId: "a", mergeScope: "turn" },
  )
  assert.equal(internalNotice.state, "ignored")
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("any wording", "internal"), false)
})

test("a permission change is said in the words of the menu", () => {
  assert.equal(terminalRuntimeNoticeText("Permission changed to yolo by you."), "Permission changed to Full access.")
  assert.equal(
    terminalRuntimeNoticeText("Mode changed to plan, permission changes to required by you when this turn ends."),
    "Mode changed to plan, permission changes to Ask first when this turn ends.",
  )
  assert.equal(terminalRuntimeNoticeText("Model changed to yolo by you."), "Model changed to Yolo.")
})

test("row 2589: model switch notice uses display name in plain prose and omits redundant 'by you'", () => {
  assert.equal(
    terminalRuntimeNoticeText("Model changes to opencode/mimo-v2.6-flash-free by you when this turn ends."),
    "Model changes to MiMo V2.6 Flash Free when this turn ends.",
  )
  assert.equal(
    terminalRuntimeNoticeText("Model changed to opencode/mimo-v2.6-flash-free by you, continuing."),
    "Model changed to MiMo V2.6 Flash Free, continuing.",
  )
  assert.equal(
    terminalRuntimeNoticeText("Model changes to opencode/mimo-v2.6-flash-free by worker-1 when this turn ends."),
    "Model changes to MiMo V2.6 Flash Free by worker-1 when this turn ends.",
  )
  assert.equal(
    terminalRuntimeNoticeText("Model changes to opencode/mimo-v2.6-flash-free by an outside agent, for you when this turn ends."),
    "Model changes to MiMo V2.6 Flash Free by an outside agent, for you when this turn ends.",
  )
  assert.equal(
    terminalRuntimeNoticeText(
      "Model changes to opencode/customx-v1 by you when this turn ends.",
      { connected: ["opencode"], default: {}, all: [{ id: "opencode", name: "OpenCode Zen", models: { "customx-v1": { id: "customx-v1", name: "CustomX V1", status: "active", variants: {} } } }] },
    ),
    "Model changes to CustomX V1 when this turn ends.",
  )
})

test("row 2175: kernel notices about cost, time limits, sudo, sign-in, lost context, settings, wakes and workflows render", () => {
  const notices = [
    "Chariox acquired boat-small without asking at 0.002 EUR per minute.",
    "Machine boat-small was released. Total cost: 0.04 EUR.",
    "Agent worker's time limit ends in about 5 minutes.",
    "Agent worker's time limit ended at 14:30. Stopped its running turn.",
    "Sudo window expires in 5 minutes.",
    "Sudo window ended.",
    "Sudo window extended by 15 minutes.",
    "Kernel restart ended a sudo window (fail closed); it may already have ended before restart. Any open work continues as a regular agent. Enter /sudo again with a fresh passkey to re-elevate.",
    "Claude sign-in on worker-1 succeeded.",
    "Claude sign-in on worker-1 failed.",
    "Claude sign-in on worker-1 was cancelled.",
    'Claude account "Work" is signed in only on your computer.',
    "The enrolled Claude token was refused.",
    "Provider session `sess-1` is no longer available. Chariox cleared it and is recovering this turn from history in a new provider session.",
    "Claude compaction failed. The next turn will start a new native session with the protected conversation handoff.",
    "Claude's current context size is unknown. The smaller model will start a fresh native session with the protected conversation handoff.",
    "The next turn starts the smaller context window from the kernel's saved history instead of resuming the larger Claude session.",
    "Provider switch failed for session `r1`. Chariox resumed the previous provider run `run-1` automatically.",
    "Skipping substitute codex/gpt-5 for agent `worker`: usage limit reached.",
    "Continued on claude/sonnet.",
    "Usage is back on codex.",
    "The kernel could not resume this agent yet: provider busy. It tries again.",
    "Model changes to gpt-5 by you when its background command ends.",
    "Instructions changed by you.",
    "This kernel was removed from the account.",
    "Skills were not delivered to this turn.",
    "Chariox updated to v0.1.2.",
    "Wake alert: durable wake state is unavailable; supervision is degraded and retrying",
    "Workflow run `wf-1` started on agent `worker`.",
    "Workflow run `wf-1` blocked node `n1` on a workspace claim: busy",
    "Workflow run `wf-1` could not schedule downstream node `n2`: busy",
    "Waiting: no account can run agent `worker`; the run starts by itself when one can.",
    "Stopped from Machines.",
  ]
  for (const text of notices) {
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(text), true, `should render: ${text}`)
    const projected = projectTerminalHistoryEntry(
      { entry_index: 1, entry: { kind: "notice", notice_kind: "status", session_id: "r1", provider_run_id: "run-1", agent_id: "a1", text } },
      { fallbackAgentId: "a1", mergeScope: "turn" },
    )
    assert.equal(projected.state, "projected", `should project: ${text}`)
    assert.equal(projected.entry.role, "status", `should be task status: ${text}`)
    assert.equal(terminalOutputEntryShouldRenderInTurn(projected.entry), true, `should draw in turn: ${text}`)
  }
})

test("row 2175: internal attachment, inbox plumbing and bare task-state lines stay suppressed", () => {
  const suppressed = [
    "",
    "   ",
    "A queued message from attachment `att-1` was added to agent `a1` in session `r1` as `q1`. Queue depth is now 2.",
    "Attachment `att-1` queued prompt `p1` for agent `a1`.",
    "Attachment `att-1` steered queued prompt `q1` to agent `a1`.",
    "Attachment `att-1` cancelled queued prompt `q1` for agent `a1`.",
    "Attachment `att-1` updated queued prompt `q1` for agent `a1`.",
    "Attachment `att-1` requested cancellation of active prompt `p1` on provider run `run-1`.",
    "Attachment `att-1` requested cancellation of active remote prompt `p1` on worker kernel `k2`.",
    "Attachment `att-1` updated configuration for session `r1`.",
    "Recovered accepted queued steer `q1` from its exact worker receipt.",
    "Agent inbox: event 42 from parent (message)",
    "Agent inbox: event 42 from parent on kernel k2 (message)",
    "Event 42 is durable and pending: redacted",
    "worker: Working.",
    "worker: Waiting.",
    "worker: Done.",
  ]
  for (const text of suppressed) {
    const notice_kind = text.trim() ? "internal" : "status"
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(text, notice_kind), false, `should suppress: ${text}`)
    const projected = projectTerminalHistoryEntry(
      { entry_index: 2, entry: { kind: "notice", notice_kind, session_id: "r1", provider_run_id: "run-1", agent_id: "a1", text } },
      { fallbackAgentId: "a1", mergeScope: "turn" },
    )
    assert.equal(projected.state, "ignored", `should not be task status: ${text}`)
  }
})
