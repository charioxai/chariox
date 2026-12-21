import { strict as assert } from "node:assert"
import test from "node:test"

import type { RuntimeSession, WorkspaceLiveSyncStatus } from "./cli-types.js"
import type { PromptMetaPart } from "@chariox/kernel-client/prompt-meta"
import {
  createSessionChromeRenderController,
  type SessionChromeRenderControllerDeps,
} from "./session-chrome-render-controller.js"

test("session chrome render controller applies attached chrome in order", () => {
  const calls: string[] = []
  const metaParts = [{ label: "model", value: "gpt" }] as unknown as PromptMetaPart[]
  const controller = createSessionChromeRenderController(createDeps({
    calls,
    attached: true,
    promptMetaParts: metaParts,
    sessionStatusMode: "working",
  }))

  controller.assignPromptStateBox("prompt-box")
  controller.assignFooterSummaryBox("footer-box")
  controller.apply()

  assert.deepEqual(calls, [
    "placeholder",
    "summary:prompt-box:footer-box:ready:muted:Session session-1 • 2 CLIs • 2 agents • Ctrl+C stop • Tab focus • ? keys:none",
    "meta:1",
    "status",
    "footers",
    "interactions",
  ])
})

test("session chrome render controller clears prompt meta while detached", () => {
  const calls: string[] = []
  const controller = createSessionChromeRenderController(createDeps({
    calls,
    attached: false,
    promptMetaParts: [{ label: "provider", value: "opencode" }] as unknown as PromptMetaPart[],
  }))

  controller.apply()

  assert.deepEqual(calls, [
    "placeholder",
    "summary:none:none:ready:muted:Waiting room • arrows • Enter • E rename • A archive • D delete • Ctrl+T keys:none",
    "meta:0",
    "status",
    "footers",
    "interactions",
  ])
})

test("session chrome render controller throttles only while activity chrome is volatile", () => {
  assert.equal(createSessionChromeRenderController(createDeps({ working: true })).shouldThrottle(), true)
  assert.equal(createSessionChromeRenderController(createDeps({ activeStatusLabel: "Stopping" })).shouldThrottle(), true)
  assert.equal(createSessionChromeRenderController(createDeps({ providerActivityLabel: "Running tool" })).shouldThrottle(), true)
  assert.equal(createSessionChromeRenderController(createDeps({ streamingAgentId: "agent-1" })).shouldThrottle(), true)
  assert.equal(createSessionChromeRenderController(createDeps()).shouldThrottle(), false)
})

function createDeps(overrides: {
  calls?: string[]
  attached?: boolean
  promptMetaParts?: PromptMetaPart[]
  sessionStatusMode?: "idle" | "working" | "disconnected"
  workspaceLiveSyncStatus?: WorkspaceLiveSyncStatus | null
  working?: boolean
  activeStatusLabel?: string | null
  providerActivityLabel?: string | null
  streamingAgentId?: string | null
  terminalWidth?: number
} = {}): SessionChromeRenderControllerDeps<Record<string, never>, string> {
  const calls = overrides.calls ?? []
  const attached = overrides.attached ?? true
  return {
    renderer: {},
    createSummaryRenderState: () => ({}),
    syncPromptPlaceholder: () => {
      calls.push("placeholder")
    },
    getFatalError: () => null,
    getSubmitting: () => false,
    getFooterHint: () => "ready",
    isAttached: () => attached,
    getSession: session,
    getConnectedClientCount: () => 2,
    getMultiAgentMode: () => true,
    getResponseLayout: () => "split",
    getSessionStatusMode: () => overrides.sessionStatusMode ?? "idle",
    getWorkspaceLiveSyncStatus: () => overrides.workspaceLiveSyncStatus ?? null,
    getHotkeyToggleLabel: () => "?",
    getTerminalWidth: () => overrides.terminalWidth ?? 80,
    getFooterFlash: () => null,
    getPromptMetaParts: () => overrides.promptMetaParts ?? [],
    setPromptMetaRenderables: (parts) => {
      calls.push(`meta:${parts.length}`)
    },
    renderStatusIndicator: () => {
      calls.push("status")
    },
    renderSplitPaneFooters: () => {
      calls.push("footers")
    },
    renderAgentInteractions: () => {
      calls.push("interactions")
    },
    getWorking: () => overrides.working ?? false,
    getActiveStatusLabel: () => overrides.activeStatusLabel ?? null,
    getProviderActivityLabel: () => overrides.providerActivityLabel ?? null,
    getStreamingAgentId: () => overrides.streamingAgentId ?? null,
    renderSummary: (options) => {
      calls.push([
        "summary",
        options.promptStateBox ?? "none",
        options.footerSummaryBox ?? "none",
        options.promptStateLabel,
        options.promptStateTone,
        options.footerSummary,
        options.footerFlash?.message ?? "none",
      ].join(":"))
    },
  }
}

// The summary box starts after the status indicator: the summary is shortened to the room that is left, not to the whole terminal.
test("the footer summary is shortened to the width left after the status indicator", () => {
  const calls: string[] = []
  const deps = createDeps({ calls, attached: false, terminalWidth: 100 })
  const controller = createSessionChromeRenderController({ ...deps, getFooterSummaryColumn: (box) => box === "footer-box" ? 17 : 0 })
  controller.assignFooterSummaryBox("footer-box")
  controller.apply()
  const summary = calls.find(call => call.startsWith("summary:"))!.split(":")[5]!
  assert.ok(summary.length <= 100 - 17, `${summary.length}: ${summary}`)
})

function session(): RuntimeSession {
  return {
    id: "session-1",
    alias: null,
    agents: [{ id: "agent-1" }, { id: "agent-2" }],
  } as unknown as RuntimeSession
}


test("directfirst r11 the TUI footer never names how the connection is established", () => {
  // A stale caller that still supplies a path label for a local-direct, relay or freshly discovered client.
  for (const label of ["Local connection", "Relay connection", "Local connection"]) {
    for (const attached of [false, true]) {
      const calls: string[] = []
      const deps = Object.assign(createDeps({ calls, attached, terminalWidth: 160 }), { getConnectionLabel: () => label })
      createSessionChromeRenderController(deps).apply()
      assert.doesNotMatch(calls.find(call => call.startsWith("summary:")) ?? "", /connection|relay|direct|local/i)
    }
  }
})

test("MP-08 / MP-10 OWNER-24 pending chrome identifies the selected session without an attachment", () => {
  const calls: string[] = []
  const controller = createSessionChromeRenderController({ ...createDeps({ calls, attached: false }), ...{ getSessionHydrating: () => true } })
  controller.apply()
  assert(calls.some(line => line.includes("Loading session session-1")))
  assert(calls.every(line => !line.includes("Waiting room")))
})

test("session chrome render controller handles non-finite terminal width or summary column without blanking footer", () => {
  const calls: string[] = []
  const controller = createSessionChromeRenderController({
    ...createDeps({ calls, attached: true, terminalWidth: Number.NaN }),
    getFooterSummaryColumn: () => Number.NaN,
  })
  controller.apply()
  const summary = calls.find((call) => call.startsWith("summary:"))!.split(":")[5]!
  assert.match(summary, /Session session-1/)
})
