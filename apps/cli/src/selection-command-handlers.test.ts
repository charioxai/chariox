import assert from "node:assert/strict"
import test from "node:test"

import { handleModelSlashCommand } from "./selection-command-handlers.js"

test("model slash command delegates to model selection", async () => {
  let selectedModel: string | null = null

  await handleModelSlashCommand({
    isAttached: () => true,
    sessionState: () => ({ id: "session-1", agents: [] }) as never,
    attachmentState: () => null,
    focusedAgentId: () => "agent-1",
    multiAgentResponseLayout: () => "split",
    flashFooter: () => {},
    applyModelSelection: async (value) => {
      selectedModel = value
    },
    applyVariantSelection: async () => {},
    logViewCommand: () => {},
    setMultiAgentResponseLayout: () => {},
    applyResponseLayout: () => {},
    updateSessionResponseLayout: async () => ({ session: {} as never, config: {} as never }),
    applySessionState: () => {},
    refreshAgentPanes: async () => {},
    saveUiPreferences: async () => {},
    rebuildTranscript: () => {},
    requestRender: () => {},
  }, {
    kind: "model",
    raw: "/model claude-headless/claude-opus-4-7",
    value: "claude-headless/claude-opus-4-7",
  })

  assert.equal(selectedModel, "claude-headless/claude-opus-4-7")
})

test("selection slash commands reject whitespace-only values", async () => {
  const footers: Array<{ message: string; tone: string }> = []
  let called = 0
  const baseDeps = {
    isAttached: () => true,
    sessionState: () => ({ id: "session-1", agents: [] }) as never,
    attachmentState: () => null,
    focusedAgentId: () => "agent-1",
    multiAgentResponseLayout: () => "split" as const,
    flashFooter: (message: string, tone: string) => { footers.push({ message, tone }) },
    applyModelSelection: async () => { called += 1 },
    applyVariantSelection: async () => { called += 1 },
    setMultiAgentResponseLayout: () => {},
    applyResponseLayout: () => {},
    updateSessionResponseLayout: async () => ({ session: {} as never, config: {} as never }),
    applySessionState: () => {},
    refreshAgentPanes: async () => {},
    saveUiPreferences: async () => {},
    rebuildTranscript: () => {},
    requestRender: () => {},
  }
  await handleModelSlashCommand(baseDeps, { kind: "model", raw: "/model   ", value: "   " })
  assert.equal(called, 0)
  assert.deepEqual(footers, [{ message: "usage: /model <provider/model>", tone: "error" }])
})

test("handleViewSlashCommand drops stale session state if Room switches mid-update", async () => {
  const { handleViewSlashCommand } = await import("./selection-command-handlers.js")
  let currentSessionId = "session-1"
  let applied = 0
  let refreshed = 0
  let saved = 0
  let releaseUpdate!: () => void
  const gate = new Promise<void>((resolve) => { releaseUpdate = resolve })

  const pending = handleViewSlashCommand({
    isAttached: () => true,
    sessionState: () => ({ id: currentSessionId, agents: [] }) as never,
    attachmentState: () => ({ id: "att-1" }) as never,
    focusedAgentId: () => "agent-1",
    multiAgentResponseLayout: () => "split",
    flashFooter: () => {},
    applyModelSelection: async () => {},
    applyVariantSelection: async () => {},
    setMultiAgentResponseLayout: () => {},
    applyResponseLayout: () => {},
    updateSessionResponseLayout: async () => {
      await gate
      return { session: { id: "session-1", agents: [] } as never, config: {} as never }
    },
    applySessionState: () => { applied += 1 },
    refreshAgentPanes: async () => { refreshed += 1 },
    saveUiPreferences: async () => { saved += 1 },
    rebuildTranscript: () => {},
    requestRender: () => {},
  }, { kind: "view", raw: "/view individual", value: "individual" })

  currentSessionId = "session-2"
  releaseUpdate()
  await pending

  assert.equal(applied, 0)
  assert.equal(refreshed, 0)
  assert.equal(saved, 0)
})
