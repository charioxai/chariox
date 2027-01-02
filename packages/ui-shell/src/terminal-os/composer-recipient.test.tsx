// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { fireEvent } from "@testing-library/react"
import { createMemoryAssistantsController, type AssistantView, type KernelDirectory, type KernelEntry, type KernelId, type PersonAssistantRow } from "@chariox/terminal-domain"
import { initialShellState } from "@chariox/terminal-os-model"
import { pendingAssistantStateFromParts, recipientView, UNAVAILABLE_ASSISTANT_LINE } from "./composer-recipient.js"
import { loadingPatience } from "./loading-patience.js"
import { openProgram } from "./programs/open-program.js"
import { id, memoryStorage, mount } from "./shell-test-support.js"

const settle = async (rounds = 6) => {
  for (let i = 0; i < rounds; i++) {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  }
}

const assistantView = (seq: number, name: string, isDefault = false): AssistantView => ({
  assistant_id: `asst-${seq}`,
  name,
  provider: "claude",
  model: "claude-sonnet-4-6",
  is_default: isDefault,
  default_since_ms: isDefault ? 1_700_000_000_000 + seq : null,
  thread: { session_id: `hidden-assistant-${seq}`, agent_id: `assistant-agent-${seq}` },
  created_at_ms: 1_700_000_000_000 + seq,
  activity: "idle",
})

const promptBar = (doc: Document) => doc.querySelector<HTMLElement>("[data-prompt-bar]")!
const promptInput = (doc: Document) => doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

test("Row 2401: recipientView keeps newly created assistant row even before list catches up, while settling restored missing keys", () => {
  const created: PersonAssistantRow = {
    id: "asst-new",
    kernel_id: "k1" as KernelId,
    machine: "studio",
    unreachable: false,
    name: "Fresh",
    is_default: true,
    status: "idle",
    provider: "claude",
    model: "claude-sonnet-4-6",
    account_profile: null,
    last_active_ms: 1_700_000_000_000,
    session_id: "hidden-new",
    agent_id: "agent-new",
  }
  const empty = new Map<string, PersonAssistantRow>()
  const nowhere = { kind: "newRoom" as const, kernelId: null }

  const fresh = recipientView({ kind: "assistant", key: "k1/asst-new", row: created }, [], empty, () => false, nowhere, () => "gone")
  assert.equal(fresh.kind, "assistant")
  const gone = recipientView({ kind: "assistant", key: "k1/asst-old", row: null }, [], empty, () => false, nowhere, () => "gone")
  assert.equal(gone.kind, "removed")
  const offline = recipientView({ kind: "assistant", key: "k1/asst-old", row: null }, [], empty, () => false, nowhere, () => "offline")
  assert.equal(offline.kind, "unavailable")
  const loading = recipientView({ kind: "assistant", key: "k1/asst-old", row: null }, [], empty, () => false, nowhere, () => "loading")
  assert.equal(loading.kind, "pending")

  // Failed directory load with missing kernel is offline/unavailable, never removed.
  assert.equal(pendingAssistantStateFromParts("failed", "missing", ""), "offline")
  assert.equal(pendingAssistantStateFromParts("ready", "missing", ""), "gone")
})

test("Row 2401: Assistants window focused with stale selected key leaves 'Loading…' once the machine lists assistants without it (desktop and phone)", async t => {
  for (const compact of [false, true]) {
    await t.test(compact ? "phone" : "desktop", async st => {
      const shell = await mount(st, {
        compact,
        shell: openProgram(initialShellState(), { programId: "assistants", kernelId: null, assistantKey: "k1/asst-gone" }),
      })
      shell.kernel.assistants = [assistantView(1, "Chief", true)]
      shell.kernel.startedPromptId = "prompt-1"
      await settle()

      // Before the machine answers, the restored key is genuinely loading.
      assert.equal(promptBar(shell.doc).dataset.composerRecipient, "pending:k1/asst-gone")
      assert.equal(promptInput(shell.doc).placeholder, "Loading…")
      assert.equal(promptInput(shell.doc).readOnly, true)

      // The machine connects and sends its RoomListSnapshot without asst-gone.
      await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
      await settle()

      assert.equal(promptBar(shell.doc).dataset.composerRecipient, "assistant:k1/asst-1", "on confirmed deletion the empty composer follows the default")
      assert.equal(promptInput(shell.doc).placeholder, "Ask Chief…")
      assert.equal(promptInput(shell.doc).readOnly, false)
      assert.equal(shell.doc.querySelector("[data-recipient-removed]"), null)
      assert.equal(shell.doc.querySelector("[data-assistant-removed]") !== null, true, "Assistants window agrees the assistant was removed")
      const newButton = shell.doc.querySelector<HTMLButtonElement>('[data-action="create-first-assistant"]')
      assert.equal(newButton?.classList.contains("button-inverted"), true, "New assistant button uses DESIGN_SPEC inverted button")
      assert.equal(newButton?.classList.contains("button-primary"), false, "New assistant button must not use undefined button-primary class")

      // Choosing a live assistant switches cleanly to it and sends to its thread without spawning a duplicate floating overlay on phone.
      if (compact) {
        // On phone the Assistants list starts collapsed behind the phone bar's Window menu trigger.
        const menuTrigger = shell.doc.querySelector<HTMLButtonElement>('button.phone-menu-trigger[data-phone-window-menu]')
        assert.ok(menuTrigger !== null, "phone top bar exposes the Window menu button to reach the assistants list")
        await shell.click('button.phone-menu-trigger[data-phone-window-menu]')
        await settle()
        assert.equal(
          shell.doc.querySelector<HTMLElement>("[data-assistants-window]")?.dataset.assistantsPanelOpen,
          "true",
          "phone menu button opens the assistants list",
        )
      }
      await shell.click('[data-assistant-item="k1/asst-1"]')
      await settle()
      assert.equal(promptBar(shell.doc).dataset.composerRecipient, "assistant:k1/asst-1")
      assert.equal(promptInput(shell.doc).placeholder, "Ask Chief…")
      assert.equal(shell.doc.querySelector("[data-recipient-removed]") === null, true)

      const input = promptInput(shell.doc)
      await act(async () => {
        fireEvent.focus(input)
        input.value = "Check status"
        fireEvent.input(input)
      })
      await shell.click('[data-action="send-prompt"]')
      await settle()
      const submits = shell.kernel.requests.filter(request => "SubmitPrompt" in request)
      assert.equal(submits.length, 1, "prompt submits to selected assistant")
      assert.equal(promptInput(shell.doc).value, "", "accepted prompt clears composer and runs onAssistantPromptSubmitted")
      if (compact) {
        assert.equal(shell.doc.querySelector(".phone-assistant") === null, true, "sending inside full-screen phone Assistants window must not open a duplicate floating overlay")
      }
    })
  }
})

test("Row 2401: failed directory load with missing kernel settles to unavailable instead of falsely removed", async t => {
  const directory: KernelDirectory = {
    list: async () => { throw new Error("network down") },
    onChanged: () => () => {},
  }
  const shell = await mount(t, {
    directory,
    shell: openProgram(initialShellState(), { programId: "assistants", kernelId: null, assistantKey: "k1/asst-1" }),
  })
  await settle()

  assert.equal(promptBar(shell.doc).dataset.composerRecipient, "unavailable:k1/asst-1")
  assert.equal(promptInput(shell.doc).placeholder, UNAVAILABLE_ASSISTANT_LINE)
  assert.equal(promptInput(shell.doc).readOnly, false)
  assert.equal(shell.doc.querySelector("[data-recipient-removed]") === null, true, "failed directory load must not claim assistant was removed")
  assert.equal(shell.doc.querySelector("[data-assistant-removed]") === null, true, "Assistants window must not claim assistant was removed on directory failure")
})

test("Row 2401: Assistants window focused with stale selected key leaves 'Loading…' even when the machine has zero assistants", async t => {
  const shell = await mount(t, {
    shell: openProgram(initialShellState(), { programId: "assistants", kernelId: null, assistantKey: "k1/asst-gone" }),
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await settle()

  assert.equal(promptBar(shell.doc).dataset.composerRecipient, "initial:k1")
  assert.notEqual(promptInput(shell.doc).placeholder, "Loading…")
  assert.equal(promptInput(shell.doc).readOnly, false)
  assert.equal(shell.doc.querySelector("[data-assistant-removed]") !== null, true)
})

test("Row 2401: Assistants window focused with a key from a removed machine settles out of 'Loading…'", async t => {
  const shell = await mount(t, {
    shell: openProgram(initialShellState(), { programId: "assistants", kernelId: null, assistantKey: "k-removed/asst-1" }),
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await settle()

  assert.equal(promptBar(shell.doc).dataset.composerRecipient, "initial:k1")
  assert.equal(promptInput(shell.doc).placeholder, "Ask an assistant…")
  assert.equal(shell.doc.querySelector("[data-recipient-removed]"), null)
  assert.equal(promptInput(shell.doc).readOnly, false)
})

test("Row 2401: Assistants window focused with a key on an offline machine settles to unavailable instead of 'Loading…' or falsely removed", async t => {
  let presence: "offline" | "online" = "offline"
  const listeners = new Set<() => void>()
  const directory: KernelDirectory = {
    list: async (): Promise<KernelEntry[]> => [{ kernelId: "k1" as KernelId, displayName: "Offline boat", issuer: "cloud", presence }],
    onChanged: listener => { listeners.add(listener); return () => { listeners.delete(listener) } },
  }
  const shell = await mount(t, {
    directory,
    shell: openProgram(initialShellState(), { programId: "assistants", kernelId: null, assistantKey: "k1/asst-1" }),
  })
  shell.kernel.assistants = [assistantView(1, "Chief", true)]
  await settle()

  assert.equal(promptBar(shell.doc).dataset.composerRecipient, "unavailable:k1/asst-1")
  assert.equal(promptInput(shell.doc).placeholder, UNAVAILABLE_ASSISTANT_LINE)
  assert.equal(promptInput(shell.doc).readOnly, false)
  assert.equal(shell.doc.querySelector("[data-recipient-removed]") === null, true, "offline machine must not claim assistant was removed")
  assert.equal(shell.doc.querySelector("[data-assistant-removed]") === null, true, "Assistants window must not claim offline assistant was removed")

  // Once the machine comes online and sends its snapshot, the assistant loads seamlessly.
  presence = "online"
  await act(async () => { for (const listener of listeners) listener() })
  await settle()
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await settle()
  assert.equal(promptBar(shell.doc).dataset.composerRecipient, "assistant:k1/asst-1")
  assert.equal(promptInput(shell.doc).placeholder, "Ask Chief…")
})

test("Row 2401: a stalled machine settles out of 'Loading…' once loading patience expires", async t => {
  const previous = loadingPatience.ms
  loadingPatience.ms = 40
  t.after(() => { loadingPatience.ms = previous })

  const shell = await mount(t, {
    shell: openProgram(initialShellState(), { programId: "assistants", kernelId: null, assistantKey: "k1/asst-slow" }),
  })
  assert.equal(promptBar(shell.doc).dataset.composerRecipient, "pending:k1/asst-slow")
  assert.equal(promptInput(shell.doc).placeholder, "Loading…")

  await settle(6)
  assert.equal(promptBar(shell.doc).dataset.composerRecipient, "unavailable:k1/asst-slow")
  assert.equal(promptInput(shell.doc).placeholder, UNAVAILABLE_ASSISTANT_LINE)
  assert.equal(promptInput(shell.doc).readOnly, false)
})

test("closing a phone floating assistant while its switched submit is in flight keeps it closed, while a new home submit opens it", async t => {
  const atlas: PersonAssistantRow = {
    id: "local", name: "Atlas", kernel_id: id("k1"), machine: "Studio", is_default: true,
    unreachable: false, status: "idle", provider: "codex", model: "small", account_profile: null, last_active_ms: null,
    session_id: "hidden-atlas", agent_id: "agent-1",
  }
  const scout: PersonAssistantRow = { ...atlas, id: "two", name: "Scout", session_id: "hidden-scout", is_default: false }
  const assistants = createMemoryAssistantsController([atlas, scout])
  const shell = await mount(t, { compact: true, storage: memoryStorage({ freshPanel: false }), assistants })
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1022 }))
  shell.kernel.startedPromptId = "accepted"

  await shell.click("[data-dock-start]")
  await shell.click('[data-assistant="k1/local"]')
  await shell.click(".phone-assistant .assistant-switch")
  await shell.click('.phone-assistant-menu [aria-checked="false"]')

  const field = promptInput(shell.doc)
  assert.equal(field.placeholder, "Ask Scout…")

  let release!: () => void
  shell.kernel.submitGate = new Promise<void>(resolve => { release = resolve })
  await act(async () => {
    fireEvent.focus(field)
    field.value = "Leave this closed"
    fireEvent.input(field)
  })
  await shell.press({ key: "Enter" }, "[data-prompt-input]")
  await shell.click('[aria-label="Close assistant"]')
  assert.equal(shell.doc.querySelector(".phone-assistant") === null, true)

  await act(async () => { release(); await shell.kernel.submitGate })
  await settle(2)
  assert.equal(shell.doc.querySelector(".phone-assistant") === null, true, "closing the floating assistant while a submit is in flight must not reopen it")

  // A subsequent submit started from Home still opens the floating assistant on the chosen assistant.
  shell.kernel.submitGate = null
  await act(async () => {
    fireEvent.focus(field)
    field.value = "Open from home"
    fireEvent.input(field)
  })
  await shell.press({ key: "Enter" }, "[data-prompt-input]")
  await settle(2)
  assert.equal(shell.doc.querySelector(".phone-assistant [data-assistant-thread]")?.getAttribute("data-assistant-thread"), "k1/two")
})

test("Row 2739: unfocused desk keeps the person's newest default assistant when its machine goes offline instead of jumping to another machine's older default", async t => {
  const k1 = id("k1")
  const k2 = id("k2")
  const olderChief: PersonAssistantRow = {
    id: "asst-chief",
    kernel_id: k1,
    machine: "Studio",
    unreachable: false,
    name: "Chief",
    is_default: true,
    default_since_ms: 1_000,
    status: "idle",
    provider: "claude",
    model: "claude-sonnet-4-6",
    account_profile: null,
    last_active_ms: 1_000,
    session_id: "hidden-chief",
    agent_id: "agent-chief",
  }
  const newerOrch: PersonAssistantRow = {
    id: "asst-orch",
    kernel_id: k2,
    machine: "Buildbox",
    unreachable: false,
    name: "Orchestrator",
    is_default: true,
    default_since_ms: 2_000,
    status: "idle",
    provider: "claude",
    model: "claude-sonnet-4-6",
    account_profile: null,
    last_active_ms: 2_000,
    session_id: "hidden-orch",
    agent_id: "agent-orch",
  }
  const listeners = new Set<() => void>()
  let k2Presence: "online" | "offline" = "online"
  const directory: KernelDirectory = {
    list: async (): Promise<KernelEntry[]> => [
      { kernelId: k1, displayName: "Studio", issuer: "cloud", presence: "online" },
      { kernelId: k2, displayName: "Buildbox", issuer: "cloud", presence: k2Presence },
    ],
    onChanged: listener => { listeners.add(listener); return () => { listeners.delete(listener) } },
  }
  const assistants = createMemoryAssistantsController([olderChief, newerOrch])
  const shell = await mount(t, { directory, assistants })
  await act(async () => {
    shell.kernel.setStatus({ state: "ready", protocol: 1041 })
  })
  await settle()

  // With nothing focused, the prompt bar aims at Orchestrator (newest default_since_ms), not Studio's older Chief.
  assert.equal(
    promptBar(shell.doc).dataset.composerRecipient,
    "assistant:k2/asst-orch",
    "unfocused desk must target the person's newest default assistant across machines",
  )

  // Buildbox goes offline for a minute while Studio stays online: unfocused desk must NOT jump to Chief.
  k2Presence = "offline"
  assistants.replace([olderChief, { ...newerOrch, unreachable: true }])
  await act(async () => { for (const listener of listeners) listener() })
  await settle()
  assert.equal(
    promptBar(shell.doc).dataset.composerRecipient,
    "assistant:k2/asst-orch",
    "unfocused desk must keep the chosen default while its machine is offline instead of jumping to Studio's older default",
  )
})
