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

test("row 2174 / row 2950: the page renders notices by the kernel's notice_kind field (error only; status, internal, missing and unknown hidden)", () => {
  for (const notice of [
    "Queued prompt ended without running: Vault locked. Send it again once the Vault is unlocked.",
    "Agent lost its worker lease: revoked.",
    'Account "Work" could not sign in and was removed.',
  ]) {
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(notice, "error"), true, notice)
    assert.equal(terminalRuntimeNoticeEntryRole("error"), "error")
    const projected = projectTerminalHistoryEntry(
      { entry_index: 7, entry: { kind: "notice", notice_kind: "error", session_id: "r", provider_run_id: "run", agent_id: "a", text: notice } },
      { fallbackAgentId: "a", mergeScope: "turn" },
    )
    assert.equal(projected.state, "projected", notice)
    if (projected.state === "projected") {
      assert.equal(projected.entry.role, "error")
      assert.equal(projected.entry.noticeKind, "error")
      assert.equal(terminalOutputEntryShouldRenderInTurn(projected.entry), true)
    }
  }

  for (const hiddenKind of ["status", "internal", undefined, "future_kind"] as const) {
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane("any wording", hiddenKind as never), false)
    const hidden = projectTerminalHistoryEntry(
      { entry_index: 9, entry: { kind: "notice", ...(hiddenKind !== undefined ? { notice_kind: hiddenKind } : {}), session_id: "r", provider_run_id: "run", agent_id: "a", text: "Wake 'build' fired" } },
      { fallbackAgentId: "a", mergeScope: "turn" },
    )
    assert.equal(hidden.state, "ignored")
  }

  const deadlineHidden = projectTerminalHistoryEntry(
    {
      entry_index: 10,
      entry: {
        kind: "notice",
        notice_kind: "internal",
        notice_reason: "agent_deadline_reached",
        text: "Agent worker's time limit ended at 2026-12-28 12:30:00 UTC.",
      },
    },
    { fallbackAgentId: "a", mergeScope: "turn" },
  )
  assert.equal(deadlineHidden.state, "ignored", "deadline ended notice must obey the one rule when its card stands there")

  const senderDeadlineRefusal = projectTerminalHistoryEntry(
    {
      entry_index: 11,
      entry: {
        kind: "notice",
        notice_kind: "error",
        notice_reason: "agent_deadline_reached",
        text: "The target’s available time ended. Start another agent to continue.",
      },
    },
    { fallbackAgentId: "a", mergeScope: "turn" },
  )
  assert.equal(senderDeadlineRefusal.state, "projected", "sender deadline refusal emitted as error stays visible")
  if (senderDeadlineRefusal.state === "projected") {
    assert.equal(senderDeadlineRefusal.entry.role, "error")
    assert.equal(senderDeadlineRefusal.entry.noticeKind, "error")
    assert.equal(senderDeadlineRefusal.entry.noticeReason, "agent_deadline_reached")
  }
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

test("row 2175 / row 2950: real error and usage-over notices render while status notices stay hidden", () => {
  const shown = [
    "Claude sign-in on worker-1 failed.",
    "The enrolled Claude token was refused.",
    "The previous provider session is no longer available. The next turn will start fresh.",
    "Claude compaction failed. The next turn will start a new session with the protected conversation handoff.",
    "Provider switch failed; resumed the previous run automatically.",
    "Usage limit reached on Work. Resumes at 12:51 UTC.",
    "Still limited on Work. Tries again at 13:21 UTC.",
    "Could not resume yet: provider busy. Trying again.",
    "This machine was removed from the account.",
    "Skills were not delivered to this turn.",
    "Storage on this machine is full. New messages are not saved until you free space.",
  ]
  for (const text of shown) {
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(text, "error"), true, `should render: ${text}`)
    const projected = projectTerminalHistoryEntry(
      { entry_index: 1, entry: { kind: "notice", notice_kind: "error", session_id: "r1", provider_run_id: "run-1", agent_id: "a1", text } },
      { fallbackAgentId: "a1", mergeScope: "turn" },
    )
    assert.equal(projected.state, "projected", `should project: ${text}`)
    assert.equal(projected.entry.role, "error")
    assert.equal(terminalOutputEntryShouldRenderInTurn(projected.entry), true, `should draw in turn: ${text}`)
  }

  const hiddenStatuses = [
    "Chariox acquired boat-small without asking at 0.002 EUR per minute.",
    "Agent worker's time limit ends in about 5 minutes.",
    "Sudo window expires in 5 minutes.",
    "Claude sign-in on worker-1 succeeded.",
    "Model changes to gpt-5 by you when its background command ends.",
    "Instructions changed by you.",
    "Wake alert: durable wake state is unavailable; supervision is degraded and retrying",
    "Stopped from Machines.",
  ]
  for (const text of hiddenStatuses) {
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(text, "status"), false, `status hidden: ${text}`)
    assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(text), false, `missing kind hidden: ${text}`)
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

test("row 2882: background-command settings-change notice names the command and omits redundant 'by you'", () => {
  const single = "Account changes to Work by you when its background command ends (cargo test)."
  const multi = "Provider changes to codex, model changes to gpt-5 by you when its background command ends (sleep 60 and 1 more)."
  assert.equal(
    terminalRuntimeNoticeText(single),
    "Account changes to Work when its background command ends (cargo test).",
  )
  assert.equal(
    terminalRuntimeNoticeText(multi),
    "Provider changes to codex, model changes to GPT-5 when its background command ends (sleep 60 and 1 more).",
  )
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(single, "status"), false)
  assert.equal(terminalRuntimeNoticeShouldRenderInAgentPane(multi, "status"), false)
})
