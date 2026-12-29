// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import { activeDesk, initialShellState, openWindow, type ShellState } from "@chariox/terminal-os-model"

import { InteractionBrowserRegion } from "../interaction-browser-region.js"
import { browserShow, featureId } from "../programs/open-program.js"
import RoomBrowser from "../room-browser.js"
import { getBrowserChromeState, sendBrowserCommand, sendBrowserRegionCommand } from "./browser-commands.js"
import { browserUiControl, runBrowserUiAction, validateBrowserUrl, type BrowserUiContext } from "./browser-ui-actions.js"
import { runShellUiAction } from "./shell-ui-actions.js"
import { createShellUiHost } from "./shell-ui-host.js"
import { shellUiState } from "./shell-ui-state.js"

function setupDom(t: { after(fn: () => void | Promise<void>): void }) {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true })
  const previous = {
    window: globalThis.window,
    document: globalThis.document,
    ResizeObserver: globalThis.ResizeObserver,
    MutationObserver: globalThis.MutationObserver,
    CustomEvent: globalThis.CustomEvent,
    Event: globalThis.Event,
    HTMLElement: globalThis.HTMLElement,
    Node: globalThis.Node,
  }
  class StubResizeObserver { observe() {} unobserve() {} disconnect() {} }
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    ResizeObserver: StubResizeObserver,
    MutationObserver: dom.window.MutationObserver,
    CustomEvent: dom.window.CustomEvent,
    Event: dom.window.Event,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    IS_REACT_ACT_ENVIRONMENT: true,
  })
  dom.window.HTMLElement.prototype.scrollTo = (() => {}) as never
  dom.window.HTMLElement.prototype.scrollIntoView = (() => {}) as never
  t.after(() => {
    dom.window.close()
    Object.assign(globalThis, previous)
  })
  return { document: dom.window.document, window: dom.window }
}

const kernel = (id: string, name: string): OutlineKernel => ({
  id: id as KernelId, name, machineName: null, lastSeenAt: null, connectivity: { state: "connected", protocol: 1060 },
  connectivityLabel: "", machinePresence: "online", availability: { listed: true }, roomList: "ready", unreadAgentCount: 0,
  projects: [{ id: "p1", name: "Landing", pinned: false, rooms: [{ room: { kernelId: id, id: "r1", title: "Landing 18", projectId: "p1", status: "idle", agentCount: 0 }, agents: [], workflows: [] }] }],
} as unknown as OutlineKernel)

function makeContext(initial: ShellState, root?: () => ParentNode, outline: readonly OutlineKernel[] = [kernel("k1", "b3"), kernel("k2", "mac")]) {
  let state = initial
  const context = (): BrowserUiContext => ({
    state,
    change: edit => { state = edit(state) },
    outline,
    currentKernel: outline[0] ?? null,
    installedApps: [],
    openInstalledApp: () => {},
    openers: {
      openApp: () => {},
      openRoom: () => {},
      openProject: () => {},
      openEnvironment: () => {},
      openWorkflow: () => {},
      toggleProjectPin: () => {},
      toggleRoomFavorite: () => {},
    },
    closeWindow: () => {},
    forceCloseWindow: () => {},
    popOutWindow: () => ({ opened: true }),
    focusWindow: () => {},
    dock: { kept: ["browser"], hidden: false, revealed: false, keep: () => {}, remove: () => {}, toggleHidden: () => {}, show: () => {} },
    panel: { open: false, pinned: false, width: "compact", setOpen: () => {}, setPinned: () => {}, setWidth: () => {}, choose: () => {} },
    roomPane: () => {},
    changeRoom: async () => ({ changed: true }),
    navigator: {
      pendingRoomDeletes: createStore([]),
      prompts: { pendingDeletes: createStore([]), undoDelete: () => {} },
      watchKernelResource: () => () => {},
      requestKernel: async () => ({}),
      undoRoomDelete: () => {},
    },
    agentSetting: async () => ({ set: false, choices: [] }),
    overlays: { desks: () => {}, shortcuts: () => {} },
    topBar: { fixed: true, toggle: () => {} },
    headers: { hidden: false, toggle: () => {} },
    fullscreen: { active: false, change: async () => {} },
    notice: null,
    rebindShortcut: () => ({ rebound: true }),
    reload: () => {},
    openSettings: () => {},
    newRoom: () => {},
    newWorkflow: () => {},
    ...(root ? { root } : {}),
  })
  return { context, state: () => state }
}

interface MockTab {
  tab_id: string
  url: string
  title: string
  can_go_back: boolean
  can_go_forward: boolean
  opened_by?: { actor_id: string; kind: "agent" | "human"; display_label: string } | null
  owner_room_id?: string
}

/** The kernel's Browser on protocol 1041+: every tab belongs to the Room the test mounts ("r1"), so the Room browser lists it. */
function fakeBrowserHost(initialTabs: MockTab[]) {
  let tabs: MockTab[] = initialTabs.map(tab => ({ owner_room_id: "r1", ...tab }))
  let activeTabId: string | null = tabs[0]?.tab_id ?? null
  let nextId = 100
  const commands: Record<string, unknown>[] = []
  const abortPending: (() => void)[] = []
  /** While set, an open waits here: the Browser stays busy opening a tab, as during the person's "+". */
  let openGate: Promise<void> | null = null
  const host = {
    open: () => ({
      client: Promise.resolve({
        localDaemonProtocolVersion: 1060,
        async send<T>(request: unknown, options?: { signal?: AbortSignal }): Promise<T> {
          const outer = (request as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
          const cmd = outer?.op === "room" ? (outer.command as Record<string, unknown>) : outer
          if (cmd) commands.push(cmd)
          if (cmd?.op === "state" || cmd?.op === "state_wait") {
            return { KernelBrowser: { result: { generation: 1, revision: `rev-${commands.length}`, active_tab_id: activeTabId, tabs: tabs.map(tab => ({ ...tab })), agent_activity: null } } } as T
          }
          if (cmd?.op === "open") {
            if (openGate) await openGate
            const tab_id = `tab-new-${++nextId}`
            const url = typeof cmd.url === "string" ? cmd.url : "https://www.google.com/"
            const created: MockTab = { tab_id, url, title: "Opened", can_go_back: false, can_go_forward: false, owner_room_id: "r1" }
            tabs.push(created)
            activeTabId = tab_id
            return { KernelBrowser: { result: { generation: 1, tab_id, active_tab_id: activeTabId, tabs: tabs.map(tab => ({ ...tab })) } } } as T
          }
          if (cmd?.op === "navigate") {
            const tab = tabs.find(candidate => candidate.tab_id === cmd.tab_id)
            if (tab && typeof cmd.url === "string") {
              tab.url = cmd.url
              tab.title = `Page ${cmd.url}`
              tab.can_go_back = true
            }
            return { KernelBrowser: { result: { generation: 1, active_tab_id: activeTabId, tabs: tabs.map(candidate => ({ ...candidate })) } } } as T
          }
          if (cmd?.op === "close") {
            tabs = tabs.filter(candidate => candidate.tab_id !== cmd.tab_id)
            if (activeTabId === cmd.tab_id) activeTabId = tabs[0]?.tab_id ?? null
            return { KernelBrowser: { result: { generation: 1, active_tab_id: activeTabId, tabs: tabs.map(candidate => ({ ...candidate })) } } } as T
          }
          if (cmd?.op === "show_tab") {
            activeTabId = String(cmd.tab_id ?? activeTabId)
            return { KernelBrowser: { result: { generation: 1, active_tab_id: activeTabId, tabs: tabs.map(candidate => ({ ...candidate })) } } } as T
          }
          if (cmd?.op === "input") {
            const key = (cmd.input as { key?: string } | undefined)?.key
            const tab = tabs.find(candidate => candidate.tab_id === cmd.tab_id)
            if (tab && key === "BrowserBack") {
              tab.url = "https://previous.example/"
              tab.can_go_back = false
              tab.can_go_forward = true
            } else if (tab && key === "BrowserForward") {
              tab.url = "https://next.example/"
              tab.can_go_back = true
              tab.can_go_forward = false
            }
            return { KernelBrowser: { result: { generation: 1, active_tab_id: activeTabId, tabs: tabs.map(candidate => ({ ...candidate })) } } } as T
          }
          if (cmd?.op === "mirror_subscribe" || cmd?.op === "display_subscribe") {
            return new Promise<T>((_resolve, reject) => {
              const abort = () => reject(new Error("test closed"))
              if (options?.signal?.aborted) { abort(); return }
              options?.signal?.addEventListener("abort", abort, { once: true })
              abortPending.push(abort)
            })
          }
          return {} as T
        },
      }),
      close: async () => { for (const stop of abortPending.splice(0)) stop() },
    }),
  }
  return {
    host: host as unknown as Parameters<typeof RoomBrowser>[0]["host"],
    commands,
    addTab(tab: MockTab) { tabs.push({ owner_room_id: "r1", ...tab }) },
    holdOpens() { let release = () => {}; openGate = new Promise<void>(resolve => { release = () => { openGate = null; resolve() } }); return release },
    stopStreams() { for (const stop of abortPending.splice(0)) stop() },
  }
}

test("validateBrowserUrl accepts http, https, about:blank, hostnames and search queries, and refuses dangerous schemes and credentials", () => {
  assert.deepEqual(validateBrowserUrl("https://example.com/path"), { ok: true, url: "https://example.com/path" })
  assert.deepEqual(validateBrowserUrl("http://localhost:3000"), { ok: true, url: "http://localhost:3000" })
  assert.deepEqual(validateBrowserUrl("about:blank"), { ok: true, url: "about:blank" })
  assert.deepEqual(validateBrowserUrl("example.com/docs"), { ok: true, url: "https://example.com/docs" })
  assert.equal(validateBrowserUrl("   ").ok, false)
  assert.equal(validateBrowserUrl("javascript:alert(1)").ok, false)
  assert.equal(validateBrowserUrl("JAVASCRIPT:void(0)").ok, false)
  assert.equal(validateBrowserUrl("data:text/html,<script>alert(1)</script>").ok, false)
  assert.equal(validateBrowserUrl("file:///etc/passwd").ok, false)
  assert.equal(validateBrowserUrl("vbscript:msgbox(1)").ok, false)
  assert.equal(validateBrowserUrl("https://user:secret@example.com").ok, false)
})

test("Row 908 browser.* actions drive a mounted RoomBrowser's real KernelBrowserController and expose live chrome state in ui_state", async t => {
  const dom = setupDom(t)
  const shellState = openWindow(initialShellState(), { id: "", kind: "feature", title: "Browser", feature: { id: "browser" }, kernel: "k1" })
  const windowId = activeDesk(shellState).focusedWindowId!
  const container = dom.document.createElement("div")
  container.setAttribute("data-window-id", windowId)
  dom.document.body.append(container)
  const root = createRoot(container)

  const mock = fakeBrowserHost([
    { tab_id: "tab-1", url: "https://start.example/", title: "Start", can_go_back: true, can_go_forward: false },
    { tab_id: "tab-agent", url: "https://agent.example/", title: "Agent Work", can_go_back: false, can_go_forward: false, opened_by: { actor_id: "a1", kind: "agent", display_label: "Ada" } },
  ])

  try {
    await act(async () => {
      root.render(<RoomBrowser host={mock.host} kernelId={"k1" as KernelId} roomId="r1" name="Browser" agents={[]} focused />)
    })
    // Wait for controller link and initial state read to populate tabs.
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })

    // 1. Live chrome state is exposed cleanly in ui_state.
    const chrome = getBrowserChromeState()
    assert.equal(chrome.browsers.length, 1)
    const uiState = shellUiState({
      state: shellState,
      outline: [kernel("k1", "b3")],
      identity: { name: "Linux · Chrome", kind: "desktop" },
      focusedAtMs: 1,
      dock: { kept: ["browser"], hidden: false },
      panel: { open: false, pinned: false, width: "compact", shows: null },
      viewport: { width: 1280, height: 800, dpr: 1 },
      theme: "dark",
      browsers: chrome.browsers,
      browserRegions: chrome.regions,
    })
    const listedBrowsers = uiState.browsers as { window?: string; machine: string; mode: string; activeTabId: string; url: string; canGoBack: boolean; canGoForward: boolean; tabs: { id: string; readOnly: boolean; openedBy?: { label: string } }[] }[]
    assert.equal(listedBrowsers.length, 1)
    assert.equal(listedBrowsers[0]!.window, windowId)
    assert.equal(listedBrowsers[0]!.machine, "b3")
    assert.equal(listedBrowsers[0]!.mode, "room")
    assert.equal(listedBrowsers[0]!.activeTabId, "tab-1")
    assert.equal(listedBrowsers[0]!.url, "https://start.example/")
    assert.equal(listedBrowsers[0]!.canGoBack, true)
    assert.equal(listedBrowsers[0]!.canGoForward, false)
    assert.equal(listedBrowsers[0]!.tabs.length, 2)
    assert.equal(listedBrowsers[0]!.tabs[1]!.id, "tab-agent")
    assert.equal(listedBrowsers[0]!.tabs[1]!.readOnly, false)
    assert.equal(listedBrowsers[0]!.tabs[1]!.openedBy?.label, "Ada")

    const { context } = makeContext(shellState, () => dom.document)
    const run = async (action: string, input: Readonly<Record<string, unknown>>) => {
      let result!: Readonly<Record<string, unknown>>
      await act(async () => { result = await runShellUiAction(context(), action, input) })
      return result
    }

    // 2. browser.navigate navigates the active tab and refuses dangerous schemes.
    await assert.rejects(() => run("browser.navigate", { url: "javascript:alert(1)" }), { code: "invalid_url" })
    const nav = await run("browser.navigate", { url: "https://docs.example/guide" })
    assert.equal(nav.url, "https://docs.example/guide")
    assert.ok(mock.commands.some(cmd => cmd.op === "navigate" && cmd.url === "https://docs.example/guide"))

    // 3. browser.back & browser.forward invoke controller.history().
    const back = await run("browser.back", {})
    assert.equal(back.direction, "back")
    assert.ok(mock.commands.some(cmd => cmd.op === "input" && (cmd.input as { key?: string })?.key === "BrowserBack"))
    await assert.rejects(() => run("browser.back", {}), { code: "cannot_go_back" })
    const forward = await run("browser.forward", {})
    assert.equal(forward.direction, "forward")
    assert.ok(mock.commands.some(cmd => cmd.op === "input" && (cmd.input as { key?: string })?.key === "BrowserForward"))
    await assert.rejects(() => run("browser.forward", {}), { code: "cannot_go_forward" })

    // 4. browser.reload reloads the active tab.
    const reloaded = await run("browser.reload", {})
    assert.equal(reloaded.tab_id, "tab-1")

    // 5. browser.tab_open opens a new tab at a URL.
    const opened = await run("browser.tab_open", { url: "https://newtab.example/" })
    const newTabId = String(opened.tab_id)
    assert.ok(newTabId.startsWith("tab-new-"))
    assert.equal(opened.url, "https://newtab.example/")

    // 6. browser.tab_focus focuses by tab_id and by index; missing inputs/tabs fail cleanly.
    await assert.rejects(() => run("browser.tab_focus", {}), { code: "invalid_input" })
    await assert.rejects(() => run("browser.tab_focus", { tab_id: "tab-missing" }), { code: "tab_not_found" })
    const focusedByIndex = await run("browser.tab_focus", { index: 1 })
    assert.equal(focusedByIndex.tab_id, "tab-agent")

    // Agent tabs are writable on L20 main: navigating an agent tab succeeds cleanly.
    const agentNav = await run("browser.navigate", { url: "https://other.example/" })
    assert.equal(agentNav.url, "https://other.example/")

    // 7. browser.tab_show discovers a newly added agent tab on the kernel and shows it in the person's view.
    mock.addTab({ tab_id: "tab-agent-fresh", url: "https://fresh-agent.example/", title: "Fresh Agent Tab", can_go_back: false, can_go_forward: false, opened_by: { actor_id: "a1", kind: "agent", display_label: "Ada" } })
    const shown = await run("browser.tab_show", { tab_id: "tab-agent-fresh" })
    assert.equal(shown.tab_id, "tab-agent-fresh")
    assert.ok(mock.commands.some(cmd => cmd.op === "show_tab" && cmd.tab_id === "tab-agent-fresh"))
    await assert.rejects(() => run("browser.tab_show", { window: windowId, tab_id: "tab-nope" }), { code: "tab_not_found" })

    // 8. browser.tab_close closes a writable tab by tab_id.
    const closed = await run("browser.tab_close", { tab_id: newTabId })
    assert.equal(closed.closed, newTabId)
    assert.ok(mock.commands.some(cmd => cmd.op === "close" && cmd.tab_id === newTabId))

    // 9. browser.view fails cleanly when no card page is attached.
    await assert.rejects(() => run("browser.view", { mode: "card" }), { code: "no_card_page" })
    const stayRoom = await run("browser.view", { mode: "room" })
    assert.equal(stayRoom.mode, "room")
  } finally {
    mock.stopStreams()
    await act(async () => { root.unmount(); await new Promise(resolve => setTimeout(resolve, 20)) })
  }
  // Unmounting clears the chrome state cleanly.
  assert.equal(getBrowserChromeState().browsers.length, 0)
})

test("browser.view switches RoomBrowser between Card page and Room browser, and card_page_active guides tab commands", async t => {
  const dom = setupDom(t)
  const shellState = openWindow(initialShellState(), { id: "", kind: "room", title: "Landing 18", kernel: "k1", roomId: "r1" })
  const windowId = activeDesk(shellState).focusedWindowId!
  const container = dom.document.createElement("div")
  container.setAttribute("data-window-id", windowId)
  dom.document.body.append(container)
  const root = createRoot(container)

  const mock = fakeBrowserHost([{ tab_id: "tab-1", url: "https://start.example/", title: "Start", can_go_back: false, can_go_forward: false }])
  const boundRegion = { tab_id: "tab-card", generation: 1, document_id: "doc-1", ref: "ref-1", origin: "https://card.example", rect: { x: 0, y: 0, width: 100, height: 100 }, viewport_width: 800, viewport_height: 600 }
  const selectedTab = { tabId: "tab-card", generation: 1, roomBrowser: { binding: { session_id: "r1", environment_id: "env-1" }, region: boundRegion } }

  try {
    await act(async () => {
      root.render(<RoomBrowser host={mock.host} kernelId={"k1" as KernelId} roomId="r1" name="Landing 18" agents={[]} focused selectedTab={selectedTab} />)
    })

    // Starts in card mode with ActionControl attributes on both tabs.
    const tabs = [...container.querySelectorAll<HTMLButtonElement>("[role='tab']")]
    assert.equal(tabs.length, 2)
    assert.equal(tabs[0]!.dataset.uiAction, "browser.view")
    assert.equal(tabs[1]!.dataset.uiAction, "browser.view")
    assert.equal(tabs[1]!.getAttribute("aria-selected"), "true")
    assert.equal(getBrowserChromeState().browsers[0]?.mode, "card")
    assert.equal(getBrowserChromeState().browsers[0]?.hasCardPage, true)

    const { context } = makeContext(shellState, () => dom.document)

    // Calling tab commands while Card page is active fails with card_page_active.
    await assert.rejects(() => runShellUiAction(context(), "browser.tab_open", {}) as Promise<unknown>, { code: "card_page_active" })

    // Switch to room browser mode via browser.view.
    await act(async () => {
      const res = await runShellUiAction(context(), "browser.view", { mode: "room" })
      assert.equal(res.mode, "room")
    })
    assert.equal(container.querySelectorAll<HTMLButtonElement>("[role='tab']")[0]!.getAttribute("aria-selected"), "true")
    assert.ok(container.querySelector("[data-room-browser]"))

    // Switch back to card mode via browser.view.
    await act(async () => {
      const res = await runShellUiAction(context(), "browser.view", { mode: "card" })
      assert.equal(res.mode, "card")
    })
    assert.equal(container.querySelectorAll<HTMLButtonElement>("[role='tab']")[1]!.getAttribute("aria-selected"), "true")
  } finally {
    mock.stopStreams()
    await act(async () => { root.unmount(); await new Promise(resolve => setTimeout(resolve, 20)) })
  }
})

test("browser.tab_show invokes InteractionBrowserRegion's Open full tab and opens a Browser window when none is mounted", async t => {
  const dom = setupDom(t)
  const container = dom.document.createElement("div")
  dom.document.body.append(container)
  const root = createRoot(container)

  const openedFullTabs: string[] = []
  const region = { tab_id: "tab-captcha", generation: 2, document_id: "doc-2", ref: "captcha-ref", origin: "https://auth.example", rect: { x: 10, y: 10, width: 200, height: 120 }, viewport_width: 800, viewport_height: 600 }
  const mock = fakeBrowserHost([])
  const emptyShell = makeContext(openWindow(initialShellState(), { id: "", kind: "files", title: "Files" }), () => dom.document)
  try {
    await act(async () => {
      root.render(<InteractionBrowserRegion region={region} browser={{ host: mock.host, kernelId: "k1" as KernelId, openFullTab: () => {} }} onOpenFullTab={tabId => openedFullTabs.push(tabId)} />)
    })

    // Button carries ActionControl data-ui-action="browser.tab_show" and region is published to ui_state registry.
    const button = container.querySelector<HTMLButtonElement>("button")!
    assert.equal(button.dataset.uiAction, "browser.tab_show")
    assert.equal(getBrowserChromeState().regions.length, 1)
    assert.equal(getBrowserChromeState().regions[0]!.ref, "captcha-ref")
    assert.equal(getBrowserChromeState().regions[0]!.tabId, "tab-captcha")

    // Calling browser.tab_show with region (or matching tab_id) calls onOpenFullTab directly.
    const viaRegion = await runShellUiAction(emptyShell.context(), "browser.tab_show", { region: "captcha-ref" })
    assert.equal(viaRegion.tab_id, "tab-captcha")
    assert.equal(viaRegion.opened_full_tab, true)
    assert.deepEqual(openedFullTabs, ["tab-captcha"])

    const viaTabId = await runShellUiAction(emptyShell.context(), "browser.tab_show", { tab_id: "tab-captcha" })
    assert.equal(viaTabId.opened_full_tab, true)
    assert.deepEqual(openedFullTabs, ["tab-captcha", "tab-captcha"])
  } finally {
    await act(async () => { root.unmount() })
  }
  assert.equal(getBrowserChromeState().regions.length, 0)

  // Calling browser.tab_show with an agent tab_id opens the kernel's Browser window with ShowRequest!
  const openedBrowser = await runShellUiAction(emptyShell.context(), "browser.tab_show", { tab_id: "tab-agent-42", machine: "mac" })
  assert.deepEqual(openedBrowser, { opened: "browser", machine: "mac", tab_id: "tab-agent-42" })
  const browserFrame = activeDesk(emptyShell.state()).windows.find(frame => featureId(frame.tabs?.[0] ?? frame) === "browser")
  assert.ok(browserFrame, "Browser window was opened on the Desk")
  assert.equal(browserFrame!.tabs?.[0]?.kernel ?? browserFrame!.kernel, "k2")
  const shown = browserShow(browserFrame!.tabs?.[0] ?? browserFrame!)
  assert.equal(shown && "tabId" in shown ? shown.tabId : undefined, "tab-agent-42")
})

test("browser.* fails clearly when targeting a non-Browser window or missing Browser/region", async () => {
  const shellState = openWindow(initialShellState(), { id: "", kind: "files", title: "Files" })
  const filesId = activeDesk(shellState).focusedWindowId!
  const { context } = makeContext(shellState)

  await assert.rejects(() => runBrowserUiAction(context(), "browser.tab_open", {}), { code: "not_a_browser_window" })
  await assert.rejects(() => runBrowserUiAction(context(), "browser.back", { window: filesId }), { code: "not_a_browser_window" })
  await assert.rejects(() => runBrowserUiAction(context(), "browser.tab_show", {}), { code: "invalid_input" })
  await assert.rejects(() => runBrowserUiAction(context(), "browser.view", { mode: "invalid" }), { code: "invalid_input" })

  assert.equal((await sendBrowserCommand(null, filesId, { kind: "back" })).ok, false)
  assert.equal((await sendBrowserRegionCommand(null, { kind: "tabShow" })).ok, false)
  assert.equal(browserUiControl("browser.tab_open", {}, filesId), `window:${filesId}`)
  assert.equal(browserUiControl("browser.tab_show", { machine: "b3", tab_id: "t1" }, filesId), "dock:browser")
  assert.equal(browserUiControl("app.open", { app: "browser" }, filesId), null)
})

test("browser.* answers what the Browser really did: refused browser_busy while a tab opens, and navigate goes to the tab it names (review P2 @ 4ef8b396e3)", async t => {
  const dom = setupDom(t)
  const shellState = openWindow(initialShellState(), { id: "", kind: "feature", title: "Browser", feature: { id: "browser" }, kernel: "k1" })
  const windowId = activeDesk(shellState).focusedWindowId!
  const container = dom.document.createElement("div")
  container.setAttribute("data-window-id", windowId)
  dom.document.body.append(container)
  const root = createRoot(container)
  const mock = fakeBrowserHost([
    { tab_id: "tab-1", url: "https://start.example/", title: "Start", can_go_back: false, can_go_forward: false },
    { tab_id: "tab-2", url: "https://second.example/", title: "Second", can_go_back: false, can_go_forward: false },
  ])
  try {
    await act(async () => { root.render(<RoomBrowser host={mock.host} kernelId={"k1" as KernelId} roomId="r1" name="Browser" agents={[]} focused />) })
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
    const { context } = makeContext(shellState, () => dom.document)
    const run = async (action: string, input: Readonly<Record<string, unknown>>) => {
      let result!: Readonly<Record<string, unknown>>
      await act(async () => { result = await runShellUiAction(context(), action, input) })
      return result
    }
    // A tab is opening (held by the kernel): every tab change an agent asks for meanwhile is refused, and nothing is sent for it.
    const release = mock.holdOpens()
    const opening = Promise.resolve(runShellUiAction(context(), "browser.tab_open", { url: "https://opening.example/" }))
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
    const sentBefore = mock.commands.length
    await assert.rejects(() => run("browser.tab_focus", { tab_id: "tab-2" }), { code: "browser_busy" })
    await assert.rejects(() => run("browser.navigate", { tab_id: "tab-1", url: "https://busy.example/" }), { code: "browser_busy" })
    await assert.rejects(() => run("browser.tab_close", { tab_id: "tab-2" }), { code: "browser_busy" })
    await assert.rejects(() => run("browser.tab_open", { url: "https://second-open.example/" }), { code: "browser_busy" })
    assert.ok(!mock.commands.slice(sentBefore).some(cmd => cmd.op === "navigate" || cmd.op === "close" || (cmd.op === "open" && cmd.url === "https://second-open.example/")), "no change was sent while busy")
    release()
    let opened!: Readonly<Record<string, unknown>>
    await act(async () => { opened = await opening })
    assert.ok(String(opened.tab_id).startsWith("tab-new-"), "the open answers with the new tab")
    // The new tab is shown; navigate naming tab-1 navigates tab-1 and says so.
    const nav = await run("browser.navigate", { tab_id: "tab-1", url: "https://named.example/" })
    assert.equal(nav.tab_id, "tab-1")
    assert.ok(mock.commands.some(cmd => cmd.op === "navigate" && cmd.tab_id === "tab-1" && cmd.url === "https://named.example/"))
  } finally {
    mock.stopStreams()
    await act(async () => { root.unmount(); await new Promise(resolve => setTimeout(resolve, 20)) })
  }
})

test("row 1810: assistant browser.tab_show opens standalone Browser with zero Rooms, parks floating phone assistant, and closes unpinned panel", async t => {
  const dom = setupDom(t)
  const phoneKernel = {
    id: "k-phone" as KernelId,
    name: "Phone",
    machineName: null,
    lastSeenAt: null,
    connectivity: { state: "connected", protocol: 1060 },
    connectivityLabel: "",
    machinePresence: "online",
    availability: { listed: true },
    roomList: "ready",
    unreadAgentCount: 0,
    projects: [],
  } as unknown as OutlineKernel
  const shell = makeContext(initialShellState(), () => dom.document, [phoneKernel])
  let panelOpen = true
  let surfaced = 0
  const uiHost = createShellUiHost({
    context: () => ({
      ...shell.context(),
      panel: {
        ...shell.context().panel,
        open: panelOpen,
        pinned: false,
        setOpen: next => { panelOpen = next },
      },
    }),
    root: () => dom.document,
    presence: createStore({ pointer: null, ring: null, using: [] }),
    onSurfaceOpened: () => { surfaced += 1 },
    wait: async () => {},
    schedule: () => () => {},
  })

  const opened = await uiHost.run({
    kernelId: "k-phone" as KernelId,
    callId: "row-1810-open",
    action: "browser.tab_show",
    input: { tab_id: "tab-assistant-1", machine: "k-phone" },
    agent: { id: "assistant-1", name: "Assistant", colour: "blue" },
  }, new AbortController().signal)
  assert.deepEqual(opened, { opened: "browser", machine: "Phone", tab_id: "tab-assistant-1" })
  const browserFrame = activeDesk(shell.state()).windows.find(frame => featureId(frame.tabs?.[0] ?? frame) === "browser")
  assert.ok(browserFrame, "standalone Browser window opens with zero user Rooms")
  const tab = browserFrame!.tabs?.[0] ?? browserFrame!
  assert.equal(tab.kernel, "k-phone")
  const shown = browserShow(tab)
  assert.equal(shown && "tabId" in shown ? shown.tabId : undefined, "tab-assistant-1")
  assert.equal(surfaced, 1, "browser.tab_show must trigger onSurfaceOpened so the floating phone assistant parks aside")
  assert.equal(panelOpen, false, "browser.tab_show must close an open unpinned phone Start/Agents panel")

  // Refused browser.tab_show must not falsely park the phone assistant.
  await assert.rejects(
    () => uiHost.run({
      kernelId: "k-phone" as KernelId,
      callId: "row-1810-invalid",
      action: "browser.tab_show",
      input: {},
      agent: { id: "assistant-1", name: "Assistant", colour: "blue" },
    }, new AbortController().signal),
    { code: "invalid_input" },
  )
  assert.equal(surfaced, 1, "failed browser.tab_show must not trigger onSurfaceOpened")
})
