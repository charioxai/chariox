// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { addWindowTab, initialShellState, openWindow } from "@chariox/terminal-os-model"
import { type KernelId, type PasskeyPopupState, type PersonAssistantRow } from "@chariox/terminal-domain"
import { loadPhoneAssistantHost, PhoneAssistantHostSlot } from "../index.js"
import { PasskeyContext } from "../passkey-context.js"
import { mount } from "../shell-test-support.js"

const makeWaitingAssistant = () => [{
  assistant_id: "assistant-00000000000000000000000000000001",
  name: "Helper",
  provider: "claude",
  model: "claude-opus-4-6",
  account_profile: null,
  effort: null,
  is_default: true,
  default_since_ms: 1_797_239_000_001,
  thread: { session_id: "hidden-assistant-1", agent_id: "assistant-agent-1" },
  machine_alias: "studio",
  activity: "waiting" as const,
  created_at_ms: 1_797_239_000_001,
}]

test("row 1816: Assistants window header and thread pane header show orange waiting dot when assistant waits", async t => {
  const singleTabShell = openWindow(initialShellState(), {
    id: "t-asst",
    kind: "feature",
    feature: { id: "assistants" },
    title: "Assistants",
  })

  const single = await mount(t, {
    shell: singleTabShell,
    beforeStart: ({ kernel }) => {
      kernel.assistants = makeWaitingAssistant()
      kernel.interactions = [{
        surface: "card",
        card_type: "provider_native_permission",
        id: "int-1",
        agent_id: "assistant-agent-1",
        kind: "permission",
        level: "normal",
        title: "Run command",
        message: "Proceed with cleanup?",
        requested_at_ms: 1,
        choices: [{ id: "yes", label: "Allow once", style: "primary" }],
      }]
    },
  })
  await act(async () => { single.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await single.kernel.pushResources()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })

  assert.ok(
    single.doc.querySelector(".window-single-title [data-tab-waiting]"),
    "single-tab Assistants window header must show the orange waiting dot",
  )
  assert.ok(
    single.doc.querySelector(".agent-head .agent-dot.waiting"),
    "AssistantThread AgentPane header must show the orange waiting dot while an interaction waits",
  )
})

test("row 1816: hidden Assistants tab shows orange waiting dot when an assistant waits", async t => {
  const singleTabShell = openWindow(initialShellState(), {
    id: "t-asst",
    kind: "feature",
    feature: { id: "assistants" },
    title: "Assistants",
  })
  const frameId = singleTabShell.desks[0]!.windows[0]!.id
  const twoTabShell = addWindowTab(singleTabShell, frameId, {
    id: "t-settings",
    kind: "feature",
    feature: { id: "settings" },
    title: "Settings",
  })

  const hidden = await mount(t, {
    shell: twoTabShell,
    beforeStart: ({ kernel }) => { kernel.assistants = makeWaitingAssistant() },
  })
  await act(async () => { hidden.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await hidden.kernel.pushResources()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })

  const asstTab = [...hidden.doc.querySelectorAll(".window-tab")].find(el => /Assistants/i.test(el.textContent || ""))
  assert.ok(asstTab, "Assistants tab is rendered in the tab strip")
  assert.ok(
    asstTab.querySelector("[data-tab-waiting]"),
    "hidden Assistants tab must show the orange waiting dot when an assistant waits",
  )
})

test("row 2995: open AssistantThread keeps Working while a turn runs with an open card, shows Waiting once the turn ends, and keeps an idle root Idle for a helper card", async t => {
  const singleTabShell = openWindow(initialShellState(), {
    id: "t-asst",
    kind: "feature",
    feature: { id: "assistants" },
    title: "Assistants",
  })

  // 1. Running turn + open card -> Working, with the card still rendered.
  const workingWithCard = await mount(t, {
    shell: singleTabShell,
    beforeStart: ({ kernel }) => {
      kernel.assistants = [{ ...makeWaitingAssistant()[0]!, activity: "working" as const }]
      kernel.working = true
      kernel.activePrompt = "prompt-1"
      kernel.interactions = [{
        surface: "card",
        card_type: "provider_native_permission",
        id: "int-working-1",
        agent_id: "assistant-agent-1",
        kind: "permission",
        level: "normal",
        title: "Run command",
        message: "Proceed with cleanup?",
        requested_at_ms: 1,
        choices: [{ id: "yes", label: "Allow once", style: "primary" }],
      }]
    },
  })
  await act(async () => { workingWithCard.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await workingWithCard.kernel.pushResources()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })

  assert.ok(
    workingWithCard.doc.querySelector(".agent-head .agent-dot.working"),
    "working assistant with an open card must show Working dot",
  )
  assert.equal(
    workingWithCard.doc.querySelector(".agent-head .agent-dot.waiting"),
    null,
    "working assistant with an open card must not be overridden to Waiting",
  )
  assert.match(
    workingWithCard.doc.body.textContent ?? "",
    /Proceed with cleanup\?/,
    "the open card must remain visible while the assistant works",
  )

  // 2. Idle root + helper's kernel card displayed in the root pane -> root stays Idle, card still visible.
  const idleWithHelperCard = await mount(t, {
    shell: singleTabShell,
    beforeStart: ({ kernel }) => {
      kernel.assistants = [{ ...makeWaitingAssistant()[0]!, activity: "idle" as const }]
      kernel.working = false
      kernel.activePrompt = null
      kernel.interactions = [{
        surface: "card",
        card_type: "Question",
        id: "work-blocked-helper-1",
        kernel_operation_id: "work-blocked-helper-1",
        related_agent_id: "helper-agent-1",
        shown_in_agent_id: "assistant-agent-1",
        kind: "choice",
        level: "warning",
        title: "Helper question",
        message: "Helper asks which branch?",
        requested_at_ms: 2,
        choices: [{ id: "dismiss", label: "Dismiss", style: "secondary" }],
      }]
    },
  })
  await act(async () => { idleWithHelperCard.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await idleWithHelperCard.kernel.pushResources()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })

  assert.equal(
    idleWithHelperCard.doc.querySelector(".agent-head .agent-dot.waiting"),
    null,
    "a helper's card displayed at the root assistant must not mark an idle root Waiting",
  )
  assert.match(
    idleWithHelperCard.doc.body.textContent ?? "",
    /Helper asks which branch\?/,
    "the helper's card must remain visible in the root assistant pane",
  )

  // 3. Idle root + helper's own question card (agent_id=helper, related_agent_id=null, shown_in_agent_id=root)
  // parsed from the wire snapshot: root stays Idle and the card stays shown and answerable in the root pane.
  const idleWithHelperQuestion = await mount(t, {
    shell: singleTabShell,
    beforeStart: ({ kernel }) => {
      kernel.assistants = [{ ...makeWaitingAssistant()[0]!, activity: "idle" as const }]
      kernel.working = false
      kernel.activePrompt = null
      kernel.interactions = [{
        surface: "card",
        card_type: "Question",
        id: "helper-orchard-1",
        agent_id: "helper-fern",
        related_agent_id: null,
        shown_in_agent_id: "assistant-agent-1",
        asker_name: "Fern",
        kind: "choice",
        level: "info",
        title: "Orchard",
        message: "Which fruit grows here?",
        requested_at_ms: 3,
        choices: [
          { id: "pear", label: "Pear", style: "secondary" },
          { id: "plum", label: "Plum", style: "secondary" },
        ],
      }]
    },
  })
  await act(async () => { idleWithHelperQuestion.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await idleWithHelperQuestion.kernel.pushResources()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })

  assert.equal(
    idleWithHelperQuestion.doc.querySelector(".agent-head .agent-dot.waiting"),
    null,
    "a helper's own question card (agent_id=helper, related_agent_id=null, shown_in_agent_id=root) must not mark an idle root Waiting",
  )
  assert.match(
    idleWithHelperQuestion.doc.body.textContent ?? "",
    /Fern · Orchard: Which fruit grows here\?/,
    "the helper's question must remain visible with the helper's name in the root pane",
  )
  const pearButton = [...idleWithHelperQuestion.doc.querySelectorAll("button")].find(button => button.textContent?.trim() === "Pear")
  assert.ok(pearButton, "the helper's question choices must remain answerable in the root pane")
  await act(async () => {
    pearButton.click()
    await new Promise(resolve => setTimeout(resolve, 60))
  })
  assert.ok(
    idleWithHelperQuestion.kernel.requests.some(entry => {
      const answer = (entry as { readonly RespondToInteraction?: { readonly interaction_id?: string; readonly choice_id?: string } }).RespondToInteraction
      return answer?.interaction_id === "helper-orchard-1" && answer?.choice_id === "pear"
    }),
    "clicking a choice on the helper's card in the root pane must send RespondToInteraction for that card",
  )
})

test("row 2995: PhoneAssistantHostSlot keeps Working with an open card, shows Waiting for its own approval once idle, and stays Idle when a helper passkey approval is active in the same session", async t => {
  await loadPhoneAssistantHost()
  const singleTabShell = openWindow(initialShellState(), {
    id: "t-asst",
    kind: "feature",
    feature: { id: "assistants" },
    title: "Assistants",
  })
  const mounted = await mount(t, {
    shell: singleTabShell,
    beforeStart: ({ kernel }) => {
      kernel.assistants = [{ ...makeWaitingAssistant()[0]!, activity: "working" as const }]
      kernel.working = true
      kernel.activePrompt = "prompt-phone-1"
      kernel.interactions = [{
        surface: "card",
        card_type: "Question",
        id: "phone-q-1",
        agent_id: "assistant-agent-1",
        kind: "choice",
        level: "info",
        title: "Question",
        message: "Phone question stays visible?",
        requested_at_ms: 3,
        choices: [{ id: "ok", label: "OK", style: "primary" }],
      }]
    },
  })
  await act(async () => { mounted.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await mounted.kernel.pushResources()

  const hostEl = mounted.doc.createElement("div")
  mounted.doc.body.appendChild(hostEl)
  const root = createRoot(hostEl)
  const kernelId = "kernel-1" as KernelId
  let passkeyState: PasskeyPopupState = { entries: [], focus: null }
  const passkeyListeners = new Set<() => void>()
  const setPasskeyState = (next: PasskeyPopupState) => {
    passkeyState = next
    for (const listener of passkeyListeners) listener()
  }
  const passkeyHub = {
    state: {
      get: () => passkeyState,
      subscribe: (listener: () => void) => {
        passkeyListeners.add(listener)
        return () => { passkeyListeners.delete(listener) }
      },
    },
    installFailures: {
      get: () => [],
      subscribe: () => () => {},
    },
  } as never
  const makePasskeyEntry = (interactionId: string, message: string): PasskeyPopupState["entries"][number] => ({
    key: `${kernelId}:${interactionId}`,
    origin: kernelId,
    confirmed: true,
    remainingMs: 60_000,
    loadContext: async () => {},
    answer: async () => {},
    prompt: {
      kind: "critical_approval",
      sessionId: "hidden-assistant-1",
      sessionAlias: "Helper",
      interactionId,
      title: "Approve one action",
      message,
      approveChoiceId: "approve",
      refuseChoiceId: "cancel",
      requestedAtMs: 4,
      expiresAtMs: Date.now() + 60_000,
    },
  })
  const makeRow = (status: PersonAssistantRow["status"]): PersonAssistantRow => ({
    id: "assistant-00000000000000000000000000000001",
    kernel_id: kernelId,
    machine: "studio",
    unreachable: false,
    name: "Helper",
    is_default: true,
    default_since_ms: 1,
    status,
    provider: "claude",
    model: "claude-opus-4-6",
    account_profile: null,
    effort: null,
    last_active_ms: 1,
    session_id: "hidden-assistant-1",
    agent_id: "assistant-agent-1",
  })
  const selectedId = "kernel-1/assistant-00000000000000000000000000000001"
  const renderSlot = (status: PersonAssistantRow["status"]) => (
    <PasskeyContext.Provider value={passkeyHub}>
      <PhoneAssistantHostSlot
        rows={[makeRow(status)]}
        navigator={mounted.navigator}
        storage={mounted.storage}
        selectedId={selectedId}
        openSequence={1}
        focused
        onSelect={() => {}}
        onClose={() => {}}
      />
    </PasskeyContext.Provider>
  )

  try {
    // 1) Working root + own open question card + active session passkey entry -> Working, card visible.
    setPasskeyState({ entries: [makePasskeyEntry("phone-q-1", "Approve root passkey action?")], focus: null })
    await act(async () => { root.render(renderSlot("working")) })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
    assert.ok(
      hostEl.querySelector(".assistant-name .agent-dot.working"),
      "PhoneAssistantHostSlot must show Working while turn runs even with an open card and active passkey entry",
    )
    assert.equal(hostEl.querySelector(".assistant-name .agent-dot.waiting")?.className ?? null, null)
    assert.match(hostEl.textContent ?? "", /Phone question stays visible\?/)

    // 2) Turn ended (idle) + own open question card -> Waiting, card still visible.
    mounted.kernel.working = false
    mounted.kernel.activePrompt = null
    mounted.kernel.assistants = [{ ...makeWaitingAssistant()[0]!, activity: "waiting" as const }]
    await act(async () => {
      mounted.kernel.emit({
        event: "agent_activity_changed",
        session_id: "hidden-assistant-1",
        agent_activity_revision: 99,
        agent_activity: { "assistant-agent-1": { working: false, waiting: true, unread_idle_output: false } },
      } as never)
      root.render(renderSlot("waiting"))
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
    assert.ok(
      hostEl.querySelector(".assistant-name .agent-dot.waiting"),
      "PhoneAssistantHostSlot must show Waiting once the turn ends with its own open card",
    )
    assert.match(hostEl.textContent ?? "", /Phone question stays visible\?/)

    // 3) Idle root + helper critical passkey approval in the same kernel/session -> approval visible, root stays Idle.
    mounted.kernel.interactions = [{
      surface: "card",
      card_type: "card_action",
      id: "card-action-helper-1",
      kernel_operation_id: "card-action:card-action-helper-1",
      related_agent_id: "assistant-helper-1",
      shown_in_agent_id: "assistant-agent-1",
      kind: "choice",
      level: "normal",
      title: "Approve one action",
      message: "Approve helper passkey action?",
      requested_at_ms: 4,
      choices: [{ id: "approve", label: "Approve", style: "primary" }],
    }]
    mounted.kernel.assistants = [{ ...makeWaitingAssistant()[0]!, activity: "idle" as const }]
    await act(async () => {
      setPasskeyState({ entries: [makePasskeyEntry("card-action-helper-1", "Approve helper passkey action?")], focus: null })
      mounted.kernel.emit({
        event: "runtime_interactions_changed",
        session_id: "hidden-assistant-1",
        active_interactions: mounted.kernel.interactions,
      } as never)
      mounted.kernel.emit({
        event: "agent_activity_changed",
        session_id: "hidden-assistant-1",
        agent_activity_revision: 100,
        agent_activity: { "assistant-agent-1": { working: false, waiting: false, unread_idle_output: false } },
      } as never)
      root.render(renderSlot("idle"))
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
    assert.equal(passkeyState.entries.length, 1, "helper passkey approval entry is active in the passkey hub")
    assert.equal(
      hostEl.querySelector(".assistant-name .agent-dot.waiting")?.className ?? null,
      null,
      "PhoneAssistantHostSlot must keep an idle root Idle when only a helper has an active passkey approval in the shared session",
    )
    assert.equal(hostEl.querySelector(".assistant-name .agent-dot.working")?.className ?? null, null)
    assert.match(hostEl.textContent ?? "", /Approve helper passkey action\?/)

    // 4) Idle root + root's own card_action approval (related_agent_id = root) -> Waiting.
    mounted.kernel.interactions = [{
      surface: "card",
      card_type: "card_action",
      id: "card-action-root-2",
      kernel_operation_id: "card-action:card-action-root-2",
      related_agent_id: "assistant-agent-1",
      shown_in_agent_id: "assistant-agent-1",
      kind: "choice",
      level: "normal",
      title: "Approve one action",
      message: "Approve root passkey action?",
      requested_at_ms: 5,
      choices: [{ id: "approve", label: "Approve", style: "primary" }],
    }]
    mounted.kernel.assistants = [{ ...makeWaitingAssistant()[0]!, activity: "waiting" as const }]
    await act(async () => {
      setPasskeyState({ entries: [makePasskeyEntry("card-action-root-2", "Approve root passkey action?")], focus: null })
      mounted.kernel.emit({
        event: "runtime_interactions_changed",
        session_id: "hidden-assistant-1",
        active_interactions: mounted.kernel.interactions,
      } as never)
      mounted.kernel.emit({
        event: "agent_activity_changed",
        session_id: "hidden-assistant-1",
        agent_activity_revision: 101,
        agent_activity: { "assistant-agent-1": { working: false, waiting: true, unread_idle_output: false } },
      } as never)
      root.render(renderSlot("waiting"))
    })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
    assert.ok(
      hostEl.querySelector(".assistant-name .agent-dot.waiting"),
      "PhoneAssistantHostSlot must show Waiting for the root's own approval",
    )
    assert.match(hostEl.textContent ?? "", /Approve root passkey action\?/)
  } finally {
    await act(async () => { root.unmount() })
    hostEl.remove()
  }
})
