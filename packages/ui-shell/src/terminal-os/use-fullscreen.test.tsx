// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore } from "@chariox/terminal-domain"
import { initialShellState } from "@chariox/terminal-os-model"

import { useFullscreen } from "./use-fullscreen.js"
import { runShellUiAction, type ShellUiContext } from "./ui-actions/shell-ui-actions.js"

interface FullscreenBridge {
  active(): Promise<boolean>
  change(wanted: boolean): Promise<boolean>
  subscribe(listener: (active: boolean) => void): () => void
}

function setupDom(t: { after(fn: () => void | Promise<void>): void }) {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true })
  const previous = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Node: globalThis.Node,
    bridge: (globalThis as { __charioxDesktopFullscreen?: FullscreenBridge }).__charioxDesktopFullscreen,
  }
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    IS_REACT_ACT_ENVIRONMENT: true,
  })
  t.after(() => {
    Object.assign(globalThis, {
      window: previous.window,
      document: previous.document,
      HTMLElement: previous.HTMLElement,
      Node: previous.Node,
    })
    if (previous.bridge === undefined) {
      delete (globalThis as { __charioxDesktopFullscreen?: FullscreenBridge }).__charioxDesktopFullscreen
    } else {
      (globalThis as { __charioxDesktopFullscreen?: FullscreenBridge }).__charioxDesktopFullscreen = previous.bridge
    }
    dom.window.close()
  })
  return dom
}

function minimalContext(fullscreen: ShellUiContext["fullscreen"]): ShellUiContext {
  const state = initialShellState()
  return {
    state,
    change: () => {},
    outline: [],
    currentKernel: null,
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
    fullscreen,
    notice: null,
    rebindShortcut: () => ({ rebound: true }),
    reload: () => {},
    openSettings: () => {},
    newRoom: () => {},
    newWorkflow: () => {},
  }
}

test("Row 2467: shell.fullscreen succeeds via Desktop native fullscreen bridge even when browser requestFullscreen refuses without user gesture", async t => {
  const dom = setupDom(t)
  // Simulate a browser rejecting programmatic requestFullscreen() because an agent call has no user activation.
  Object.defineProperty(dom.window.document.documentElement, "requestFullscreen", {
    configurable: true,
    value: () => Promise.reject(new DOMException("API can only be initiated by a user gesture.", "NotAllowedError")),
  })

  let nativeActive = false
  const listeners = new Set<(active: boolean) => void>()
  const bridgeCalls: boolean[] = []
  ;(globalThis as { __charioxDesktopFullscreen?: FullscreenBridge }).__charioxDesktopFullscreen = {
    active: async () => nativeActive,
    change: async (wanted: boolean) => {
      bridgeCalls.push(wanted)
      nativeActive = wanted
      for (const listener of listeners) listener(nativeActive)
      return nativeActive
    },
    subscribe: listener => {
      listeners.add(listener)
      return () => { listeners.delete(listener) }
    },
  }

  let current!: ReturnType<typeof useFullscreen>
  function Harness() {
    current = useFullscreen()
    return null
  }

  const host = dom.window.document.createElement("div")
  dom.window.document.body.append(host)
  const root = createRoot(host)
  try {
    await act(async () => { root.render(<Harness />) })

    assert.equal(current.active, false)
    // Agent invokes shell.fullscreen(true) without any user gesture.
    let result: unknown
    await act(async () => {
      result = await runShellUiAction(minimalContext(current), "shell.fullscreen", { fullscreen: true })
    })
    assert.deepEqual(result, { fullscreen: true })
    assert.deepEqual(bridgeCalls, [true])
    assert.equal(current.active, true)

    // External native leave-full-screen event (e.g. Esc / OS menu) updates active state.
    await act(async () => {
      nativeActive = false
      for (const listener of listeners) listener(false)
    })
    assert.equal(current.active, false)

    // Agent toggles fullscreen back on without specifying boolean, then exits cleanly.
    await act(async () => {
      result = await runShellUiAction(minimalContext(current), "shell.fullscreen", {})
    })
    assert.deepEqual(result, { fullscreen: true })
    assert.equal(current.active, true)

    await act(async () => {
      result = await runShellUiAction(minimalContext(current), "shell.fullscreen", { fullscreen: false })
    })
    assert.deepEqual(result, { fullscreen: false })
    assert.equal(current.active, false)
  } finally {
    await act(async () => { root.unmount() })
  }
})

test("Row 2467: stale initial bridge.active() resolution never clobbers a newer fullscreen transition", async t => {
  const dom = setupDom(t)
  let resolveInitial!: (value: boolean) => void
  const initialPromise = new Promise<boolean>(resolve => { resolveInitial = resolve })
  ;(globalThis as { __charioxDesktopFullscreen?: FullscreenBridge }).__charioxDesktopFullscreen = {
    active: () => initialPromise,
    change: async wanted => wanted,
    subscribe: () => () => {},
  }

  let current!: ReturnType<typeof useFullscreen>
  function Harness() {
    current = useFullscreen()
    return null
  }
  const host = dom.window.document.createElement("div")
  dom.window.document.body.append(host)
  const root = createRoot(host)
  try {
    await act(async () => { root.render(<Harness />) })
    await act(async () => {
      await runShellUiAction(minimalContext(current), "shell.fullscreen", { fullscreen: true })
    })
    assert.equal(current.active, true)
    // Late stale initial read resolving to false must be ignored.
    await act(async () => {
      resolveInitial(false)
      await initialPromise
    })
    assert.equal(current.active, true)
  } finally {
    await act(async () => { root.unmount() })
  }
})

test("Row 2467: shell.fullscreen still uses document.documentElement.requestFullscreen when no native bridge exists (managed kiosk or browser)", async t => {
  const dom = setupDom(t)
  let fsEl: Element | null = null
  Object.defineProperty(dom.window.document, "fullscreenElement", {
    configurable: true,
    get: () => fsEl,
  })
  Object.defineProperty(dom.window.document.documentElement, "requestFullscreen", {
    configurable: true,
    value: async () => {
      fsEl = dom.window.document.documentElement
      dom.window.document.dispatchEvent(new dom.window.Event("fullscreenchange"))
    },
  })
  Object.defineProperty(dom.window.document, "exitFullscreen", {
    configurable: true,
    value: async () => {
      fsEl = null
      dom.window.document.dispatchEvent(new dom.window.Event("fullscreenchange"))
    },
  })

  let current!: ReturnType<typeof useFullscreen>
  function Harness() {
    current = useFullscreen()
    return null
  }
  const host = dom.window.document.createElement("div")
  dom.window.document.body.append(host)
  const root = createRoot(host)
  try {
    await act(async () => { root.render(<Harness />) })

    let result: unknown
    await act(async () => {
      result = await runShellUiAction(minimalContext(current), "shell.fullscreen", { fullscreen: true })
    })
    assert.deepEqual(result, { fullscreen: true })
    assert.equal(current.active, true)

    await act(async () => {
      result = await runShellUiAction(minimalContext(current), "shell.fullscreen", { fullscreen: false })
    })
    assert.deepEqual(result, { fullscreen: false })
    assert.equal(current.active, false)
  } finally {
    await act(async () => { root.unmount() })
  }
})

test("Row 2467 P3: Desktop native bridge refusal reports window failure instead of browser user-click message", async t => {
  const dom = setupDom(t)
  ;(globalThis as { __charioxDesktopFullscreen?: FullscreenBridge }).__charioxDesktopFullscreen = {
    active: async () => false,
    change: async () => false,
    subscribe: () => () => {},
  }

  let current!: ReturnType<typeof useFullscreen>
  function Harness() {
    current = useFullscreen()
    return null
  }
  const host = dom.window.document.createElement("div")
  dom.window.document.body.append(host)
  const root = createRoot(host)
  try {
    await act(async () => { root.render(<Harness />) })
    assert.equal(current.native, true)
    await assert.rejects(
      async () => {
        await act(async () => {
          await runShellUiAction(minimalContext(current), "shell.fullscreen", { fullscreen: true })
        })
      },
      (err: { code?: string; message?: string }) => {
        assert.equal(err.code, "fullscreen_refused")
        assert.match(err.message ?? "", /window did not enter full screen/i)
        assert.doesNotMatch(err.message ?? "", /browser|click/i)
        return true
      },
    )
  } finally {
    await act(async () => { root.unmount() })
  }
})
