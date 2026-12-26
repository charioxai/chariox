// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { activeTabForFrame, type WindowTab } from "./window-tabs.js"
import { activeDesk, addDesk, addWindowTab, focusWindow, initialShellState, openWindow, switchDesk, type ShellState } from "./shell-state.js"
import { minimizeWindow, openOrRevealRoomWindow, revealWindow } from "./window-arrangement.js"
import { decodeShellState, encodeShellState } from "./shell-state-storage.js"
import { shellPromptContext } from "./prompt-context.js"
import {
  arrangeRoomViewTiles, closeRoomViewTile, moveRoomView, openRoomView, removeRoomView, resizeRoomViews, roomLayoutOf, roomViewIds,
  rememberedSubAgents, requestRoomBrowserPage, selectRoomSubAgent, selectRoomView, selectRoomWorkflow, setRoomSubAgents, showRoomWorkflowRun, takeRoomRevealHit, toggleRoomViewsFullScreen, type RememberedSubAgent,
} from "./room-view-state.js"
import { roomOpenViews } from "./room-catalog.js"

const worker: readonly RememberedSubAgent[] = [{ id: "w1", name: "first", word: "running" }]
const kinds = ["room", "workflow"] as const
type Kind = (typeof kinds)[number]

function windowOf(kind: Kind = "room", roomId = "r1", title = "Release") {
  const state = openWindow(initialShellState(), { id: "", title, kind, kernel: "k1", roomId })
  const frame = activeDesk(state).windows.at(-1)!
  return { state, windowId: frame.id, tabId: activeTabForFrame(frame).id }
}
const tabOf = (state: ShellState, tabId: string): WindowTab => {
  for (const desk of state.desks) for (const frame of desk.windows) for (const tab of frame.tabs ?? [frame]) if (tab.id === tabId) return tab
  throw new Error(`no tab ${tabId}`)
}
const groupsOf = (state: ShellState, tabId: string) => roomLayoutOf(tabOf(state, tabId)).groups.map(group => group.ids)
const select = (state: ShellState, w: { windowId: string; tabId: string }, ...ids: string[]) => ids.reduce((current, id) => selectRoomView(current, w.windowId, w.tabId, id), state)

for (const kind of kinds) {
  const main = kind === "room" ? "agents" : "workflow"
  const related = kind === "room" ? "workflows" : "agents"

  test(`RW-B-01 ${kind}: a window starts with its main view alone`, () => {
    const w = windowOf(kind)
    const layout = roomLayoutOf(tabOf(w.state, w.tabId))
    assert.equal(layout.main, main)
    assert.deepEqual(layout.groups, [])
    assert.equal(layout.panelSection, main)
    assert.deepEqual(roomViewIds(tabOf(w.state, w.tabId)).slice(0, 3), kind === "room" ? ["agents", "workflows", "collaborators"] : ["workflow", "agents", "collaborators"])
  })

  test(`RW-B-02 ${kind}: a second secondary view stacks as a tab of the focused group instead of replacing it`, () => {
    const w = windowOf(kind)
    const opened = openRoomView(openRoomView(select(w.state, w, "collaborators"), w.windowId, w.tabId, "browser"), w.windowId, w.tabId, "history")
    assert.deepEqual(groupsOf(opened, w.tabId), [["collaborators", "browser", "history"]])
    assert.equal(roomLayoutOf(tabOf(opened, w.tabId)).groups[0]!.active, "history")
    assert.equal(roomLayoutOf(tabOf(opened, w.tabId)).panelSection, "history")
  })

  test(`RW-B-03 ${kind}: selecting a tab activates it, selecting the main view keeps every secondary view`, () => {
    const w = windowOf(kind)
    const stacked = select(w.state, w, "collaborators", related)
    const picked = selectRoomView(stacked, w.windowId, w.tabId, "collaborators")
    assert.equal(roomLayoutOf(tabOf(picked, w.tabId)).groups[0]!.active, "collaborators")
    const main1 = selectRoomView(picked, w.windowId, w.tabId, main)
    assert.equal(roomLayoutOf(tabOf(main1, w.tabId)).panelSection, main)
    assert.deepEqual(groupsOf(main1, w.tabId), groupsOf(picked, w.tabId), "the secondary views stay beside the main view")
  })

  test(`RW-B-04 ${kind}: closing a tab closes only that view, the next tab is active, the last tab closes the tile and returns to the main view`, () => {
    const w = windowOf(kind)
    let state = select(w.state, w, "collaborators", related)
    state = closeRoomViewTile(state, w.windowId, w.tabId, related)
    assert.deepEqual(groupsOf(state, w.tabId), [["collaborators"]])
    assert.equal(roomLayoutOf(tabOf(state, w.tabId)).panelSection, "collaborators")
    state = closeRoomViewTile(state, w.windowId, w.tabId, "collaborators")
    assert.deepEqual(groupsOf(state, w.tabId), [])
    assert.equal(roomLayoutOf(tabOf(state, w.tabId)).panelSection, main)
    assert.equal(closeRoomViewTile(state, w.windowId, w.tabId, main), state, "the main view cannot be closed")
  })

  test(`RW-B-05 ${kind}: arrange makes a tile per view and a new view then joins the active tile`, () => {
    const w = windowOf(kind)
    let state = select(w.state, w, "collaborators", related)
    state = arrangeRoomViewTiles(state, w.windowId, w.tabId)
    assert.deepEqual(groupsOf(state, w.tabId), [["collaborators"], [related]])
    state = openRoomView(state, w.windowId, w.tabId, "slices")
    assert.deepEqual(groupsOf(state, w.tabId), [["collaborators"], [related, "slices"]])
  })

  test(`RW-B-06 ${kind}: dropping a tile on another combines them, dropping a tab on its own tile splits it below`, () => {
    const w = windowOf(kind)
    let state = arrangeRoomViewTiles(select(openRoomView(openRoomView(w.state, w.windowId, w.tabId, "browser"), w.windowId, w.tabId, "history"), w, "collaborators"), w.windowId, w.tabId)
    assert.deepEqual(groupsOf(state, w.tabId), [["browser"], ["history"], ["collaborators"]])
    state = moveRoomView(state, w.windowId, w.tabId, "collaborators", 0, { wholeGroup: true })
    assert.deepEqual(groupsOf(state, w.tabId), [["browser", "collaborators"], ["history"]])
    state = moveRoomView(state, w.windowId, w.tabId, "collaborators", 0, { split: true })
    assert.deepEqual(groupsOf(state, w.tabId), [["browser"], ["collaborators"], ["history"]])
    assert.equal(moveRoomView(state, w.windowId, w.tabId, main, 0), state, "the main view is never moved")
  })

  test(`RW-B-07 ${kind}: expanded secondary views leave on selecting the main view and when none is left`, () => {
    const w = windowOf(kind)
    let state = toggleRoomViewsFullScreen(select(w.state, w, "collaborators"), w.windowId, w.tabId)
    assert.equal(roomLayoutOf(tabOf(state, w.tabId)).fullScreen, true)
    state = selectRoomView(state, w.windowId, w.tabId, main)
    assert.equal(roomLayoutOf(tabOf(state, w.tabId)).fullScreen, false)
    state = toggleRoomViewsFullScreen(toggleRoomViewsFullScreen(select(state, w, "collaborators"), w.windowId, w.tabId), w.windowId, w.tabId)
    state = toggleRoomViewsFullScreen(state, w.windowId, w.tabId)
    state = closeRoomViewTile(state, w.windowId, w.tabId, "collaborators")
    assert.equal(roomLayoutOf(tabOf(state, w.tabId)).fullScreen, false)
    assert.equal(toggleRoomViewsFullScreen(state, w.windowId, w.tabId), state, "nothing to expand")
  })
}

test("RW-B-08 opening a catalog view lists it once in every window of the Room, on every Desk, and activates it only where it was opened", () => {
  const first = windowOf("room", "r1")
  let state = openWindow(first.state, { id: "", title: "Flow", kind: "workflow", kernel: "k1", roomId: "r1", workflowId: "w1" })
  const workflowFrame = activeDesk(state).windows.at(-1)!
  const workflow = { windowId: workflowFrame.id, tabId: activeTabForFrame(workflowFrame).id }
  state = openWindow(state, { id: "", title: "Other", kind: "room", kernel: "k1", roomId: "r2" })
  const other = activeDesk(state).windows.at(-1)!
  const otherTabId = activeTabForFrame(other).id
  state = addDesk(state)
  const elsewhere = openWindow(state, { id: "", title: "Release again", kind: "room", kernel: "k1", roomId: "r1" })
  const againFrame = activeDesk(elsewhere).windows.at(-1)!
  const againTabId = activeTabForFrame(againFrame).id
  const home = switchDesk(elsewhere, elsewhere.desks[0]!.id)
  const opened = openRoomView(openRoomView(home, first.windowId, first.tabId, "browser"), first.windowId, first.tabId, "browser")
  for (const id of [first.tabId, workflow.tabId, againTabId]) assert.deepEqual(roomOpenViews(tabOf(opened, id)), ["browser"], id)
  assert.deepEqual(roomOpenViews(tabOf(opened, otherTabId)), [], "another Room is untouched")
  assert.equal(roomLayoutOf(tabOf(opened, first.tabId)).panelSection, "browser")
  assert.equal(roomLayoutOf(tabOf(opened, workflow.tabId)).panelSection, "workflow", "the other window keeps its own view")
  assert.deepEqual(groupsOf(opened, workflow.tabId), [])
})

test("RW-B-09 removing a view from the Room takes it out of every window's list and layout", () => {
  const first = windowOf("room", "r1")
  let state = openWindow(first.state, { id: "", title: "Flow", kind: "workflow", kernel: "k1", roomId: "r1", workflowId: "w1" })
  const workflowFrame = activeDesk(state).windows.at(-1)!
  const workflow = { windowId: workflowFrame.id, tabId: activeTabForFrame(workflowFrame).id }
  state = openRoomView(openRoomView(state, workflow.windowId, workflow.tabId, "browser"), workflow.windowId, workflow.tabId, "history")
  state = select(openRoomView(state, first.windowId, first.tabId, "browser"), first, "collaborators")
  state = removeRoomView(state, workflow.windowId, workflow.tabId, "browser")
  for (const id of [first.tabId, workflow.tabId]) {
    assert.deepEqual(roomOpenViews(tabOf(state, id)), ["history"])
    assert.ok(!roomLayoutOf(tabOf(state, id)).groups.some(group => group.ids.includes("browser")))
    assert.ok(!roomViewIds(tabOf(state, id)).includes("browser"))
  }
  assert.equal(roomLayoutOf(tabOf(state, workflow.tabId)).groups[0]!.active, "history")
})

test("RW-B-10 a header close keeps the view in the Room's list so its row can open it again", () => {
  const w = windowOf("room")
  let state = openRoomView(w.state, w.windowId, w.tabId, "browser")
  state = closeRoomViewTile(state, w.windowId, w.tabId, "browser")
  assert.deepEqual(roomOpenViews(tabOf(state, w.tabId)), ["browser"])
  assert.deepEqual(groupsOf(state, w.tabId), [])
  state = selectRoomView(state, w.windowId, w.tabId, "browser")
  assert.deepEqual(groupsOf(state, w.tabId), [["browser"]])
})

test("RW-B-11 the arrangement of every window survives a reload and each window keeps its own", () => {
  const a = windowOf("room", "r1", "A")
  let state = openWindow(a.state, { id: "", title: "B", kind: "room", kernel: "k1", roomId: "r2" })
  const bFrame = activeDesk(state).windows.at(-1)!
  const b = { windowId: bFrame.id, tabId: activeTabForFrame(bFrame).id }
  state = openRoomView(openRoomView(state, a.windowId, a.tabId, "browser"), a.windowId, a.tabId, "history")
  state = arrangeRoomViewTiles(state, a.windowId, a.tabId)
  state = resizeRoomViews(state, a.windowId, a.tabId, "main", "secondary", 0.3)
  state = toggleRoomViewsFullScreen(state, a.windowId, a.tabId)
  state = select(state, b, "collaborators")
  const restored = decodeShellState(encodeShellState(state, "person"), "person")
  assert.equal(restored.kind, "restored")
  assert.deepEqual(groupsOf(restored.state, a.tabId), [["browser"], ["history"]])
  assert.equal(roomLayoutOf(tabOf(restored.state, a.tabId)).fullScreen, true)
  assert.equal(roomLayoutOf(tabOf(restored.state, a.tabId)).sizes.main, 0.6)
  assert.deepEqual(groupsOf(restored.state, b.tabId), [["collaborators"]])
})

test("RW-B-12 a view this build does not offer is dropped from the list and the layout", () => {
  const w = windowOf("room")
  const tab = tabOf(w.state, w.tabId)
  tab.openViews = ["retired-view", "browser"]
  tab.panelSection = "retired-view"
  tab.secondaryViewGroups = [{ ids: ["retired-view", "browser"], active: "retired-view" }]
  assert.deepEqual(roomOpenViews(tab), ["browser"])
  const layout = roomLayoutOf(tab)
  assert.deepEqual(layout.groups.map(group => group.ids), [["browser"]])
  assert.equal(layout.panelSection, "agents")
})

test("RW-B-13 resizing keeps sizes per pane key in the window", () => {
  const w = windowOf("room")
  let state = select(w.state, w, "collaborators")
  state = resizeRoomViews(state, w.windowId, w.tabId, "main", "secondary", 0.25)
  state = resizeRoomViews(state, w.windowId, w.tabId, "main", "secondary", 5)
  const sizes = roomLayoutOf(tabOf(state, w.tabId)).sizes
  assert.equal(sizes.main! / (sizes.main! + sizes.secondary!), 0.875)
})

test("RW-B-15 choosing a workflow brings its view forward only when it is not on screen, and clears the node target", () => {
  const w = windowOf("room")
  let state = select(w.state, w, "workflows", "collaborators")
  assert.equal(roomLayoutOf(tabOf(state, w.tabId)).panelSection, "collaborators")
  tabOf(state, w.tabId).selectedNodeId = "n"
  state = selectRoomWorkflow(state, w.windowId, w.tabId, "second")
  assert.equal(roomLayoutOf(tabOf(state, w.tabId)).panelSection, "workflows", "the hidden tab comes forward")
  assert.equal(tabOf(state, w.tabId).workflowId, "second")
  assert.equal(tabOf(state, w.tabId).selectedNodeId, null)
  state = selectRoomView(state, w.windowId, w.tabId, "agents")
  state = selectRoomWorkflow(state, w.windowId, w.tabId, "third")
  assert.equal(roomLayoutOf(tabOf(state, w.tabId)).panelSection, "agents", "a workflow already on screen keeps the focus where it is")
})

test("RW-B-16 a window created after a view was opened starts with the Room's opened views", () => {
  const first = windowOf("room", "r1")
  const opened = openRoomView(openRoomView(first.state, first.windowId, first.tabId, "browser"), first.windowId, first.tabId, "history")
  const another = openWindow(opened, { id: "", title: "Release again", kind: "room", kernel: "k1", roomId: "r1" })
  const anotherFrame = activeDesk(another).windows.at(-1)!
  const anotherTabId = activeTabForFrame(anotherFrame).id
  const flow = openWindow(another, { id: "", title: "Flow", kind: "workflow", kernel: "k1", roomId: "r1", workflowId: "w1" })
  const flowFrame = activeDesk(flow).windows.at(-1)!
  const flowTabId = activeTabForFrame(flowFrame).id
  const tabbed = addWindowTab(flow, first.windowId, { id: "", title: "Release tab", kind: "room", kernel: "k1", roomId: "r1" })
  const tabbedTabId = activeTabForFrame(activeDesk(tabbed).windows.find(frame => frame.id === first.windowId)!).id
  const unrelated = openWindow(tabbed, { id: "", title: "Other", kind: "room", kernel: "k1", roomId: "r2" })
  const unrelatedTabId = activeTabForFrame(activeDesk(unrelated).windows.at(-1)!).id
  for (const id of [anotherTabId, flowTabId, tabbedTabId]) {
    assert.deepEqual(roomOpenViews(tabOf(unrelated, id)), ["browser", "history"], id)
    assert.deepEqual(roomViewIds(tabOf(unrelated, id)).slice(-2), ["browser", "history"], id)
  }
  assert.deepEqual(roomOpenViews(tabOf(unrelated, unrelatedTabId)), [], "another Room starts empty")
  const removed = removeRoomView(unrelated, anotherFrame.id, anotherTabId, "browser")
  for (const id of [first.tabId, anotherTabId, flowTabId, tabbedTabId]) assert.deepEqual(roomOpenViews(tabOf(removed, id)), ["history"], id)
})

for (const kind of kinds) {
  test(`A7 ${kind}: the sub-agents the window last saw are kept as listed, and a value that is not that list names none`, () => {
    const w = windowOf(kind)
    const kept = setRoomSubAgents(w.state, w.windowId, w.tabId, [...worker, { id: "w2", name: "second", word: "done" }, { id: "w3", name: "third", word: "idle" }])
    assert.deepEqual(rememberedSubAgents(tabOf(kept, w.tabId)).map(row => `${row.id}:${row.name}:${row.word}`), ["w1:first:running", "w2:second:done", "w3:third:idle"])
    assert.equal(setRoomSubAgents(kept, w.windowId, w.tabId, [...worker, { id: "w2", name: "second", word: "done" }, { id: "w3", name: "third", word: "idle" }]), kept, "no change when the same")
    assert.notEqual(setRoomSubAgents(kept, w.windowId, w.tabId, [{ ...worker[0]!, word: "done" }]), kept, "a changed word is kept")
    assert.deepEqual(rememberedSubAgents({ id: "t", subAgents: true }), [])
    assert.deepEqual(rememberedSubAgents({ id: "t", subAgents: [{ id: "w1", name: "first", word: "gone" }] }), [])
  })

  test(`A7 ${kind}: the Sub-agents view is a view of the window only while the Room agent has sub-agents`, () => {
    const w = windowOf(kind)
    assert.ok(!roomViewIds(tabOf(w.state, w.tabId)).includes("subagents"))
    assert.equal(selectRoomView(w.state, w.windowId, w.tabId, "subagents"), w.state, "nothing to select while there are none")
    const live = setRoomSubAgents(w.state, w.windowId, w.tabId, worker)
    assert.deepEqual(roomViewIds(tabOf(live, w.tabId)).filter(id => id === "subagents"), ["subagents"])
    assert.equal(setRoomSubAgents(live, w.windowId, w.tabId, worker), live, "no change when already present")
    const shown = selectRoomView(openRoomView(live, w.windowId, w.tabId, "browser"), w.windowId, w.tabId, "subagents")
    assert.deepEqual(groupsOf(shown, w.tabId), [["browser", "subagents"]])
    assert.equal(roomLayoutOf(tabOf(shown, w.tabId)).panelSection, "subagents")
  })

  test(`A7 ${kind}: the tree going empty takes the view out and leaves the other views as when a view is closed`, () => {
    const w = windowOf(kind)
    const main = kind === "room" ? "agents" : "workflow"
    const alone = selectRoomView(setRoomSubAgents(w.state, w.windowId, w.tabId, worker), w.windowId, w.tabId, "subagents")
    const gone = setRoomSubAgents(alone, w.windowId, w.tabId, [])
    const layout = roomLayoutOf(tabOf(gone, w.tabId))
    assert.deepEqual(layout.groups, [], "no empty tile is left")
    assert.equal(layout.panelSection, main, "the window returns to the main view")
    assert.ok(!roomViewIds(tabOf(gone, w.tabId)).includes("subagents"))
    const beside = selectRoomView(openRoomView(setRoomSubAgents(w.state, w.windowId, w.tabId, worker), w.windowId, w.tabId, "browser"), w.windowId, w.tabId, "subagents")
    const without = setRoomSubAgents(beside, w.windowId, w.tabId, [])
    assert.deepEqual(groupsOf(without, w.tabId), [["browser"]])
    assert.equal(roomLayoutOf(tabOf(without, w.tabId)).panelSection, main, "back on the main view; the other tile stays")
  })
}

test("a window action for a Room that has two windows lands in the one focused last and brings it forward", () => {
  let state = openWindow(initialShellState(), { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "r1" })
  state = openWindow(state, { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "r1" })
  const [older, newer] = activeDesk(state).windows.map(frame => frame.id) as [string, string]
  const page = { tabId: "page-1", generation: 1, roomBrowser: {binding:{session_id:"r1",environment_id:"leased-env"},region:{tab_id:"page-1",ref:"fresh",generation:1,document_id:"doc",origin:"https://example.test",rect:{x:0,y:0,width:100,height:50},viewport_width:1280,viewport_height:800}} }
  const shown = (current: ShellState) => activeDesk(current).windows.map(frame => ({ id: frame.id, run: activeTabForFrame(frame).workflowRunId, page: (activeTabForFrame(frame).browserPage as { tabId: string } | undefined)?.tabId, minimized: !!frame.minimized }))
  const focus = (current: ShellState) => activeDesk(current).focusedWindowId

  state = minimizeWindow(state, older)
  assert.equal(focus(state), newer)
  const runInNewer = showRoomWorkflowRun(state, "k1", "r1", "wf", "run-1")
  assert.deepEqual(shown(runInNewer), [{ id: older, run: undefined, page: undefined, minimized: true }, { id: newer, run: "run-1", page: undefined, minimized: false }])
  const pageInNewer = requestRoomBrowserPage(state, "k1", "r1", page)
  assert.deepEqual(activeDesk(pageInNewer).windows.flatMap(frame=>frame.tabs??[frame]).find(tab=>tab.browserPage)?.browserPage,page,"full-tab routing retains the validated Room/environment and browser document")
  assert.deepEqual(shown(pageInNewer), [{ id: older, run: undefined, page: undefined, minimized: true }, { id: newer, run: undefined, page: "page-1", minimized: false }])

  const olderFocused = focusWindow(revealWindow(state, older), older)
  assert.equal(focus(olderFocused), older)
  const runInOlder = showRoomWorkflowRun(minimizeWindow(olderFocused, newer), "k1", "r1", "wf", "run-2")
  assert.deepEqual(shown(runInOlder), [{ id: older, run: "run-2", page: undefined, minimized: false }, { id: newer, run: undefined, page: undefined, minimized: true }])
  assert.equal(focus(runInOlder), older)
  const pageInOlder = requestRoomBrowserPage(minimizeWindow(olderFocused, newer), "k1", "r1", page)
  assert.deepEqual(shown(pageInOlder), [{ id: older, run: undefined, page: "page-1", minimized: false }, { id: newer, run: undefined, page: undefined, minimized: true }])})

test("opening a Room that has two windows brings forward the one focused last", () => {
  const room = { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "r1" } as const
  let state = openWindow(openWindow(initialShellState(), room), room)
  const [older, newer] = activeDesk(state).windows.map(frame => frame.id) as [string, string]
  state = minimizeWindow(state, older)
  assert.equal(activeDesk(openOrRevealRoomWindow(state, room)).focusedWindowId, newer)
  const swapped = minimizeWindow(focusWindow(revealWindow(state, older), older), newer)
  const opened = openOrRevealRoomWindow(swapped, room)
  assert.equal(activeDesk(opened).focusedWindowId, older)
  assert.equal(activeDesk(opened).windows.length, 2)
})

test("opening a Room on an agent brings its open window forward on that agent instead of opening another", () => {
  const room = { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "r1" } as const
  const first = openWindow(initialShellState(), room)
  const state = minimizeWindow(first, activeDesk(first).windows[0]!.id)
  const opened = openOrRevealRoomWindow(state, { ...room, agentId: "agent-2" })
  const [frame] = activeDesk(opened).windows
  assert.equal(activeDesk(opened).windows.length, 1, "no second window")
  assert.ok(!frame!.minimized, "the window comes back")
  assert.equal(activeTabForFrame(frame!).promptAgentId, "agent-2", "on the chosen agent")
})

test("reopening a Room on an agent while a view fills the window or Workflows is chosen shows that agent's pane and composer, tiles kept", () => {
  const w = windowOf()
  const tiled = openRoomView(w.state, w.windowId, w.tabId, "browser")
  const covered = toggleRoomViewsFullScreen(selectRoomView(tiled, w.windowId, w.tabId, "browser"), w.windowId, w.tabId)
  const onWorkflows = selectRoomView(tiled, w.windowId, w.tabId, "workflows")
  for (const [label, state] of [["a view fills the window", covered], ["Workflows chosen", onWorkflows]] as const) {
    const opened = openOrRevealRoomWindow(state, { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "r1", agentId: "agent-2" })
    const layout = roomLayoutOf(tabOf(opened, w.tabId))
    assert.equal(activeDesk(opened).windows.length, 1, `${label}: no second window`)
    assert.equal(layout.panelSection, "agents", `${label}: the Agents view is in front`)
    assert.equal(layout.fullScreen, false, `${label}: no view covers the panes`)
    assert.deepEqual(layout.groups, roomLayoutOf(tabOf(state, w.tabId)).groups, `${label}: the tiles keep their places`)
    const context = shellPromptContext(opened)
    assert.ok(context.window?.kind === "room" && context.window.activeAgentId === "agent-2", `${label}: the composer is addressed to the chosen agent`)
  }
})

test("a conversation line asked for an open Room rides on its tab until its window has shown it", () => {
  const room = { id: "", title: "Release", kind: "room", kernel: "k1", roomId: "r1" } as const
  const first = openWindow(initialShellState(), room)
  const hit = { sequence: 42, line: "the answer", query: "answer" }
  const asked = openOrRevealRoomWindow(minimizeWindow(first, activeDesk(first).windows[0]!.id), { ...room, agentId: "agent-2", revealHit: hit })
  const [frame] = activeDesk(asked).windows
  const tab = activeTabForFrame(frame!)
  assert.equal(activeDesk(asked).windows.length, 1)
  assert.deepEqual(tab.revealHit, hit, "the Room tab carries the line to reveal")
  const taken = takeRoomRevealHit(asked, frame!.id, tab.id)
  assert.equal(activeTabForFrame(activeDesk(taken).windows[0]!).revealHit, undefined, "and drops it once shown")
})

test("reloading a Room keeps the sub-agent stripe the person opened", () => {
  const w = windowOf()
  const history = setRoomSubAgents(w.state, w.windowId, w.tabId, [...worker, { id: "w2", name: "second", word: "done" }])
  const selected = selectRoomSubAgent(history, w.windowId, w.tabId, "w2")
  const restored = decodeShellState(encodeShellState(selected, "person"), "person")
  assert.equal(restored.kind, "restored")
  const tab = tabOf(restored.state, w.tabId)
  assert.equal(tab.focusedSubAgentId, "w2")
  assert.equal(roomLayoutOf(tab).panelSection, "subagents")
  assert.equal(selectRoomSubAgent(selected, w.windowId, w.tabId, "unknown"), selected)
  assert.equal(tabOf(setRoomSubAgents(restored.state, w.windowId, w.tabId, worker), w.tabId).focusedSubAgentId, undefined)
})
