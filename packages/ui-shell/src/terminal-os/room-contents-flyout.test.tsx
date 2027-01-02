// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelId, type Navigator, type OutlineKernel, type OutlineRoom } from "@chariox/terminal-domain"
import { recordedSessionStateReply } from "@chariox/terminal-domain/dist/kernel-wire/recorded-kernel-wire.fixture.js"
import { DataProvider } from "./data/data-context.js"
import { RoomContentsFlyout, stackedHoverSwitchMs } from "./room-contents-flyout.js"

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true

function makeKernel(): OutlineKernel {
  return {
    id: "k-1" as KernelId,
    name: "studio-alpha",
    connectivity: { state: "connected" },
    roomList: { state: "ready" },
    projects: [],
  } as unknown as OutlineKernel
}

function makeRoom(): OutlineRoom {
  return {
    room: { id: "room-1", title: "Demo Room" },
    agents: [
      { id: "a-1", kernelId: "k-1" as KernelId, roomId: "room-1", name: "agent-1", status: "idle", createdAtMs: 1000, provider: "" },
      { id: "a-2", kernelId: "k-1" as KernelId, roomId: "room-1", name: "agent-2", status: "idle", createdAtMs: 2000, provider: "" },
    ],
    workflows: [{ id: "wf-1", name: "Build Flow" }],
  } as unknown as OutlineRoom
}

function makeNavigator(): Navigator {
  const emptySub = () => () => {}
  const emptyMap = new Map()
  const emptyChange = { seq: 0, key: "" }
  const emptyAgents = { byKernel: {} }
  const emptyLaunch = { byKernel: {} }
  const emptyKernels = { order: [], byId: {} }
  return {
    kernels: { get: () => emptyKernels, subscribe: emptySub },
    launch: { get: () => emptyLaunch, subscribe: emptySub },
    agents: { get: () => emptyAgents, subscribe: emptySub },
    prompts: {
      configurationSnapshot: () => null,
      configuration: async () => null,
      pendingSettings: { get: () => emptyMap, subscribe: emptySub },
      afterTurn: { get: () => emptyMap, subscribe: emptySub },
      withPendingSettings: (_agent: unknown, c: unknown) => c,
      configurationChanges: { get: () => emptyChange, subscribe: emptySub },
      pending: { get: () => emptyMap, subscribe: emptySub },
      appliesAfterTurn: () => false,
      hideAgent: async () => {},
      deleteAgentWithUndo: () => {},
    },
    warmLaunch: () => {},
    rememberAgentConfiguration: () => {},
    openViewLink: () => ({
      send: async () => recordedSessionStateReply({ session: { id: "room-1", collaborators: [] } }),
      onEvent: emptySub,
      watchRoomList: async () => {},
      watchResources: async () => {},
      watchSession: async () => {},
      unwatchSession: async () => {},
      status: () => ({ state: "ready" }),
      onStatus: emptySub,
      close: async () => {},
    }),
    watchKernelResource: emptySub,
    requestKernel: async () => ({}),
    changeRoom: async () => ({ changed: true, reason: "" }),
    deleteRoomWithUndo: () => {},
  } as unknown as Navigator
}

function mockBox(el: HTMLElement, rect: { left: number; top: number; width: number; height: number }) {
  Object.defineProperty(el, "offsetWidth", { configurable: true, get: () => rect.width })
  Object.defineProperty(el, "offsetHeight", { configurable: true, get: () => rect.height })
  el.getBoundingClientRect = () => {
    const left = Number.parseFloat(el.style.left) || rect.left
    const top = Number.parseFloat(el.style.top) || rect.top
    return {
      left,
      top,
      right: left + rect.width,
      bottom: top + rect.height,
      width: rect.width,
      height: rect.height,
      x: left,
      y: top,
      toJSON: () => ({}),
    } as DOMRect
  }
}

function pointerEnter(el: Element, from: Element | null = null) {
  const EventCtor = typeof window.PointerEvent === "function" ? window.PointerEvent : window.MouseEvent
  if (from) from.dispatchEvent(new EventCtor("pointerout", { bubbles: true, relatedTarget: el }))
  el.dispatchEvent(new EventCtor("pointerover", { bubbles: true, relatedTarget: from }))
}

test("row 2592: moving pointer down across sibling rows into stacked secondary/tertiary submenus preserves selection on 390px while desktop hover still switches", async t => {
  const origWidth = window.innerWidth
  const origHeight = window.innerHeight
  const origHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { configurable: true, value: false })
  const shell = document.createElement("div")
  shell.className = "shell"
  const mount = document.createElement("div")
  const anchor = document.createElement("button")
  shell.appendChild(mount)
  shell.appendChild(anchor)
  document.body.appendChild(shell)
  mockBox(anchor, { left: 136, top: 76, width: 96, height: 96 })

  const root = createRoot(mount)
  t.after(async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: origWidth })
    Object.defineProperty(window, "innerHeight", { configurable: true, value: origHeight })
    if (origHidden) Object.defineProperty(document, "hidden", origHidden)
    else delete (document as unknown as { hidden?: boolean }).hidden
    await act(async () => root.unmount())
    shell.remove()
  })

  // 1. Narrow 390px viewport: stacked vertical submenus preserve selection across sibling pointer-enter.
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 })
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 844 })

  const nav = makeNavigator()
  const kernel = makeKernel()
  const entry = makeRoom()
  const store = createDataStore({ principal: "person-1", persistence: null })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <RoomContentsFlyout
          navigator={nav}
          kernel={kernel}
          entry={entry}
          anchor={anchor}
          focusOnOpen={false}
          openRoom={() => {}}
          openWorkflow={() => {}}
          close={() => {}}
          keepOpen={() => {}}
          delayClose={() => {}}
        />
      </DataProvider>,
    )
  })

  const primary = shell.querySelector<HTMLElement>(".session-flyout-primary")!
  assert.ok(primary)
  mockBox(primary, { left: 146, top: 76, width: 236, height: 260 })
  const agentsBtn = primary.querySelector<HTMLElement>('[data-sidebar-flyout-group="agents"]')!
  const workflowsBtn = primary.querySelector<HTMLElement>('[data-sidebar-flyout-group="workflows"]')!
  const collabBtn = primary.querySelector<HTMLElement>('[data-sidebar-flyout-group="collaborators"]')!
  mockBox(agentsBtn, { left: 152, top: 120, width: 220, height: 32 })
  mockBox(workflowsBtn, { left: 152, top: 156, width: 220, height: 32 })
  mockBox(collabBtn, { left: 152, top: 192, width: 220, height: 32 })

  // Hover Agents -> opens secondary submenu.
  await act(async () => { pointerEnter(agentsBtn) })
  const secondary = shell.querySelector<HTMLElement>(".session-flyout-secondary")!
  assert.ok(secondary, "secondary submenu opens on hovering Agents")
  mockBox(secondary, { left: 0, top: 0, width: 214, height: 96 })
  const flushResize = () => act(async () => {
    window.dispatchEvent(new window.Event("resize"))
  })
  await flushResize()
  assert.equal(secondary.getAttribute("aria-label"), "Agents")
  assert.ok(Number.parseFloat(secondary.style.top) >= primary.getBoundingClientRect().bottom, `secondary stacks below primary on 390px (got top=${secondary.style.top}, primary bottom=${primary.getBoundingClientRect().bottom})`)

  // Move mouse downward across Workflows and Collaborators into the stacked Agents submenu.
  await act(async () => {
    pointerEnter(workflowsBtn, agentsBtn)
    pointerEnter(collabBtn, workflowsBtn)
    pointerEnter(secondary, collabBtn)
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, stackedHoverSwitchMs + 40)) })
  assert.equal(shell.querySelector<HTMLElement>(".session-flyout-secondary")?.getAttribute("aria-label"), "Agents", "crossing Workflows/Collaborators into secondary must preserve stacked Agents submenu even past dwell time")

  // Hover agent-1 -> opens tertiary details submenu stacked below secondary.
  const agent1Btn = secondary.querySelector<HTMLElement>('[data-sidebar-flyout-agent="a-1"]')!
  const agent2Btn = secondary.querySelector<HTMLElement>('[data-sidebar-flyout-agent="a-2"]')!
  assert.ok(agent1Btn && agent2Btn)
  mockBox(agent1Btn, { left: 152, top: 348, width: 200, height: 32 })
  mockBox(agent2Btn, { left: 152, top: 384, width: 200, height: 32 })

  await act(async () => { pointerEnter(agent1Btn, collabBtn) })
  const tertiary = shell.querySelector<HTMLElement>(".session-flyout-tertiary")!
  assert.ok(tertiary, "tertiary agent details opens on hovering agent-1")
  mockBox(tertiary, { left: 0, top: 0, width: 232, height: 220 })
  await flushResize()
  assert.equal(tertiary.getAttribute("aria-label"), "agent-1 details")
  assert.ok(Number.parseFloat(tertiary.style.top) >= secondary.getBoundingClientRect().bottom, "tertiary stacks below secondary on 390px")

  // Move mouse downward across agent-2 into stacked agent-1 details -> preserves agent-1 details!
  await act(async () => {
    pointerEnter(agent2Btn, agent1Btn)
    pointerEnter(tertiary, agent2Btn)
  })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, stackedHoverSwitchMs + 40)) })
  assert.equal(shell.querySelector<HTMLElement>(".session-flyout-tertiary")?.getAttribute("aria-label"), "agent-1 details", "crossing agent-2 into tertiary must preserve stacked agent-1 details even past dwell time")

  // Returning from tertiary and deliberately resting pointer on agent-2 switches tertiary to agent-2 details!
  await act(async () => { pointerEnter(agent2Btn, tertiary) })
  assert.equal(shell.querySelector<HTMLElement>(".session-flyout-tertiary")?.getAttribute("aria-label"), "agent-1 details", "agent-2 does not switch instantaneously on enter while stacked")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, stackedHoverSwitchMs + 40)) })
  assert.equal(shell.querySelector<HTMLElement>(".session-flyout-tertiary")?.getAttribute("aria-label"), "agent-2 details", "deliberate hover on agent-2 switches stacked details to agent-2")

  // Deliberate hover on Workflows also switches stacked primary branch; click switches immediately.
  await act(async () => { pointerEnter(workflowsBtn, agent2Btn) })
  await act(async () => { await new Promise(resolve => setTimeout(resolve, stackedHoverSwitchMs + 40)) })
  assert.equal(shell.querySelector<HTMLElement>(".session-flyout-secondary")?.getAttribute("aria-label"), "Workflows", "deliberate hover on Workflows switches stacked branch")

  // 2. Wide 1440px viewport: side-by-side hover still switches branches immediately (no dwell delay).
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 })
  Object.defineProperty(window, "innerHeight", { configurable: true, value: 900 })
  await flushResize()
  await act(async () => { pointerEnter(agentsBtn, workflowsBtn) })
  assert.equal(shell.querySelector<HTMLElement>(".session-flyout-secondary")?.getAttribute("aria-label"), "Agents", "wide viewport switches back to Agents immediately on pointer enter")
})
