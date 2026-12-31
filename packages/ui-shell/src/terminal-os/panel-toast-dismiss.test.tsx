// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  createStore,
  defaultAgentsPanelChoices,
  type KernelId,
  type Navigator,
  type PersonAgents,
} from "@chariox/terminal-domain"

import { AgentsPanel } from "./agents-panel/agents-panel.js"
import { AgentsPanelSlot, type AgentsPanelState } from "./agents-panel-slot.js"
import { DataProvider } from "./data/data-context.js"
import { AppDevModePanel } from "./programs/app-dev-mode-panel.js"
import { AppFolderGrantsPanel } from "./programs/app-folder-grants-panel.js"
import { AppViewAgentPane } from "./programs/app-view-agent-pane-view.js"
import { useMenuKeys } from "./use-choice-menu.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true, HTMLElement: window.HTMLElement })

const kernelId = "kernel-1" as KernelId

function dispatchRealPress(target: HTMLElement): void {
  const view = target.ownerDocument.defaultView ?? window
  const Pointer = view.PointerEvent ?? view.MouseEvent
  const pointerInit = { bubbles: true, cancelable: true, composed: true, button: 0, clientX: 20, clientY: 20, isPrimary: true }
  const mouseInit = { bubbles: true, cancelable: true, composed: true, button: 0, clientX: 20, clientY: 20, detail: 1 }
  target.dispatchEvent(new Pointer("pointerdown", pointerInit))
  target.dispatchEvent(new Pointer("pointerup", pointerInit))
  target.dispatchEvent(new view.MouseEvent("click", mouseInit))
}

function makeFakeNavigator(): Navigator {
  return {
    requestKernel: async () => ({}),
    kernels: createStore([]),
    rooms: createStore([]),
    sessions: createStore([]),
    agents: createStore([]),
    prompts: { pendingDeletes: createStore([]) },
  } as unknown as Navigator
}

function makeEmptyAgents(): PersonAgents {
  return {
    rows: [],
    totals: { working: 0, waiting: 0, blocked: 0, done: 0, idle: 0 },
    groups: { machines: [], projects: [], rooms: [] },
  }
}

function mountHost(t: test.TestContext) {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell variant-a"></div>`
  document.body.append(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const root = createRoot(shellEl)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })
  return { host, shellEl, root }
}

function BottomToasts({ onDsUndo, onRoomUndo }: { readonly onDsUndo: () => void; readonly onRoomUndo: () => void }) {
  return <>
    <div id="desktop-outside">Desktop</div>
    <div className="ds-toast-region">
      <div className="ds-toast" role="status" data-undo-delete="agent-1">
        <span className="ds-toast-message">Agent deleted</span>
        <button type="button" id="ds-undo-btn" onClick={onDsUndo}>Undo</button>
      </div>
    </div>
    <div className="toast" role="status" data-undo-room-delete="room-1">
      <span>Room deleted</span>
      <button type="button" id="room-undo-btn" onClick={onRoomUndo}>Undo</button>
    </div>
  </>
}

test("AgentsPanelSlot (unpinned) stays open on bottom toast buttons and closes on outside press", async t => {
  const { shellEl, root } = mountHost(t)
  let closes = 0, dsUndos = 0, roomUndos = 0

  function Harness() {
    const [open, setOpen] = useState(true)
    const startRef = useRef<HTMLButtonElement>(null)
    const panel: AgentsPanelState = {
      open,
      preferences: { pinned: false, width: "compact" },
      beside: false,
      toggle: () => setOpen(v => !v),
      setOpen,
      controls: { width: "compact", pinned: false, setWidth: () => {}, setPinned: () => {}, close: () => { closes++; setOpen(false) } },
    }
    return <>
      <BottomToasts onDsUndo={() => { dsUndos++ }} onRoomUndo={() => { roomUndos++ }} />
      <button ref={startRef} type="button" id="start">Start</button>
      <AgentsPanelSlot panel={panel} start={() => startRef.current}>{() => <div>Agents</div>}</AgentsPanelSlot>
    </>
  }

  await act(async () => root.render(<Harness />))
  await act(async () => dispatchRealPress(shellEl.querySelector("#ds-undo-btn")!))
  assert.equal(dsUndos, 1, "ds-toast-region Undo button runs")
  assert.equal(closes, 0, "unpinned AgentsPanelSlot stays open on ds-toast-region button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#room-undo-btn")!))
  assert.equal(roomUndos, 1, ".toast Undo button runs")
  assert.equal(closes, 0, "unpinned AgentsPanelSlot stays open on .toast button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#desktop-outside")!))
  assert.equal(closes, 1, "outside press beside toasts closes unpinned AgentsPanelSlot")
})

test("AgentsPanel (pinned expanded) stays expanded on bottom toast buttons and collapses on outside press", async t => {
  const { shellEl, root } = mountHost(t)
  let collapses = 0, dsUndos = 0, roomUndos = 0
  const nav = makeFakeNavigator()
  const agents = makeEmptyAgents()
  const dataStore = createDataStore({ principal: "person-1", persistence: null })

  function Harness() {
    const [width, setWidth] = useState<"compact" | "expanded">("expanded")
    const startRef = useRef<HTMLButtonElement>(null)
    return <DataProvider store={dataStore}>
      <BottomToasts onDsUndo={() => { dsUndos++ }} onRoomUndo={() => { roomUndos++ }} />
      <button ref={startRef} type="button" id="start">Start</button>
      <AgentsPanel
        navigator={nav}
        agents={agents}
        place={{
          width,
          pinned: true,
          setWidth: next => { if (next === "compact") collapses++; setWidth(next) },
          setPinned: () => {},
          close: () => {},
        }}
        choices={defaultAgentsPanelChoices}
        change={() => {}}
        search=""
        onSearch={() => {}}
        selected={null}
        takeFocus={false}
        startButton={() => startRef.current}
        onOpen={() => {}}
        changeRoom={async () => true}
        onSeeArchive={() => {}}
        favoriteRooms={[]}
        toggleFavorite={() => {}}
        pinnedProjects={[]}
        toggleProjectPin={() => {}}
      />
    </DataProvider>
  }

  await act(async () => root.render(<Harness />))
  await act(async () => dispatchRealPress(shellEl.querySelector("#ds-undo-btn")!))
  assert.equal(dsUndos, 1)
  assert.equal(collapses, 0, "pinned expanded AgentsPanel stays expanded on ds-toast-region button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#room-undo-btn")!))
  assert.equal(roomUndos, 1)
  assert.equal(collapses, 0, "pinned expanded AgentsPanel stays expanded on .toast button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#desktop-outside")!))
  assert.equal(collapses, 1, "outside press beside toasts collapses pinned expanded AgentsPanel")
})

test("AppViewAgentPane (floating drawer) stays open on bottom toast buttons and collapses on outside press", async t => {
  const { shellEl, root } = mountHost(t)
  let collapses = 0, dsUndos = 0, roomUndos = 0
  const nav = makeFakeNavigator()

  function Harness() {
    const [drawerOpen, setDrawerOpen] = useState(true)
    return <>
      <BottomToasts onDsUndo={() => { dsUndos++ }} onRoomUndo={() => { roomUndos++ }} />
      <AppViewAgentPane
        navigator={nav}
        kernelId={kernelId}
        pane={{
          placement: "floating",
          preset: "drawer",
          size: 320,
          drawerOpen,
          userOverridden: false,
          lastOpenPlacement: "floating",
        }}
        onSelectPlacement={() => {}}
        onResize={() => {}}
        onCollapse={() => { collapses++; setDrawerOpen(false) }}
      />
    </>
  }

  await act(async () => root.render(<Harness />))
  await act(async () => dispatchRealPress(shellEl.querySelector("#ds-undo-btn")!))
  assert.equal(dsUndos, 1)
  assert.equal(collapses, 0, "floating AppViewAgentPane stays open on ds-toast-region button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#room-undo-btn")!))
  assert.equal(roomUndos, 1)
  assert.equal(collapses, 0, "floating AppViewAgentPane stays open on .toast button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#desktop-outside")!))
  assert.equal(collapses, 1, "outside press beside toasts collapses floating AppViewAgentPane")
})

test("AppDevModePanel stays open on bottom toast buttons and closes on outside press", async t => {
  const { shellEl, root } = mountHost(t)
  let closes = 0, dsUndos = 0, roomUndos = 0
  const nav = makeFakeNavigator()

  function Harness() {
    const [open, setOpen] = useState(true)
    return <>
      <BottomToasts onDsUndo={() => { dsUndos++ }} onRoomUndo={() => { roomUndos++ }} />
      {open ? (
        <AppDevModePanel
          navigator={nav}
          kernelId={kernelId}
          roomId="room-1"
          onClose={() => { closes++; setOpen(false) }}
        />
      ) : null}
    </>
  }

  await act(async () => root.render(<Harness />))
  await act(async () => dispatchRealPress(shellEl.querySelector("#ds-undo-btn")!))
  assert.equal(dsUndos, 1)
  assert.equal(closes, 0, "AppDevModePanel stays open on ds-toast-region button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#room-undo-btn")!))
  assert.equal(roomUndos, 1)
  assert.equal(closes, 0, "AppDevModePanel stays open on .toast button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#desktop-outside")!))
  assert.equal(closes, 1, "outside press beside toasts closes AppDevModePanel")
})

test("AppFolderGrantsPanel stays open on bottom toast buttons and closes on outside press", async t => {
  const { shellEl, root } = mountHost(t)
  let closes = 0, dsUndos = 0, roomUndos = 0
  const nav = makeFakeNavigator()

  function Harness() {
    const [open, setOpen] = useState(true)
    return <>
      <BottomToasts onDsUndo={() => { dsUndos++ }} onRoomUndo={() => { roomUndos++ }} />
      {open ? (
        <AppFolderGrantsPanel
          navigator={nav}
          kernelId={kernelId}
          installationId="inst-1"
          roomId="room-1"
          onClose={() => { closes++; setOpen(false) }}
        />
      ) : null}
    </>
  }

  await act(async () => root.render(<Harness />))
  await act(async () => dispatchRealPress(shellEl.querySelector("#ds-undo-btn")!))
  assert.equal(dsUndos, 1)
  assert.equal(closes, 0, "AppFolderGrantsPanel stays open on ds-toast-region button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#room-undo-btn")!))
  assert.equal(roomUndos, 1)
  assert.equal(closes, 0, "AppFolderGrantsPanel stays open on .toast button press")

  await act(async () => dispatchRealPress(shellEl.querySelector("#desktop-outside")!))
  assert.equal(closes, 1, "outside press beside toasts closes AppFolderGrantsPanel")
})

test("Menu (useMenuKeys) still closes when pressing a bottom toast button", async t => {
  const { shellEl, root } = mountHost(t)
  let closes = 0, dsUndos = 0

  function Menu({ anchor, onClose }: { readonly anchor: HTMLElement; readonly onClose: () => void }) {
    const ref = useRef<HTMLDivElement>(null)
    useMenuKeys(anchor, ref, onClose)
    return <div ref={ref} role="menu"><button type="button">Item</button></div>
  }
  function Harness() {
    const [open, setOpen] = useState(true)
    const [anchor, setAnchor] = useState<HTMLButtonElement | null>(null)
    return <>
      <BottomToasts onDsUndo={() => { dsUndos++ }} onRoomUndo={() => {}} />
      <button ref={setAnchor} type="button">Trigger</button>
      {open && anchor ? <Menu anchor={anchor} onClose={() => { closes++; setOpen(false) }} /> : null}
    </>
  }

  await act(async () => root.render(<Harness />))
  await act(async () => dispatchRealPress(shellEl.querySelector("#ds-undo-btn")!))
  assert.equal(dsUndos, 1)
  assert.equal(closes, 1, "a menu still closes on any outside press including a bottom toast button")
})
