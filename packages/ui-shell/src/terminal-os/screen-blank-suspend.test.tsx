// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createDataStore, deviceLockResource, type DeviceLockState, type KernelId, type OutlineKernel } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { useEnforcedScreenBlanked } from "./data/use-lock-enforcement.js"
import { ScreenBlankedContext, ScreenLockedContext } from "./screen-lock-context.js"
import RoomBrowser from "./room-browser.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"

function makeOutline(id: string): OutlineKernel {
  return { id: id as KernelId, name: id, state: "online", protocol: 1041 } as unknown as OutlineKernel
}

function makeLock(overrides: Partial<DeviceLockState> = {}): DeviceLockState {
  return {
    pin_configured: false,
    locked: false,
    chariox_locked: false,
    shell_locked: false,
    screen_blanked: false,
    failed_attempts: 0,
    enforced_for_client: true,
    ...overrides,
  }
}

test("Row 1484: useEnforcedScreenBlanked reflects only enforced local kiosk blanking, never remote kernels", async () => {
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>")
  const prevWindow = globalThis.window
  const prevDoc = globalThis.document
  const prevElem = globalThis.Element
  ;(globalThis as { window?: unknown }).window = dom.window
  ;(globalThis as { document?: unknown }).document = dom.window.document
  ;(globalThis as { Element?: unknown }).Element = dom.window.Element
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const store = createDataStore({ principal: "person-1", persistence: null })
  const localId = "k-local" as KernelId
  const remoteId = "k-remote" as KernelId
  const outline = [makeOutline("k-local"), makeOutline("k-remote")]
  let observed = false

  function Probe() {
    observed = useEnforcedScreenBlanked(outline)
    return null
  }

  const root = createRoot(dom.window.document.getElementById("root")!)
  try {
    await act(async () => {
      root.render(<DataProvider store={store}><Probe /></DataProvider>)
    })
    assert.equal(observed, false, "unblanked by default")

    // Remote phone blanked (enforced_for_client=false) must NOT suspend a remote desktop viewer.
    await act(async () => {
      store.put(deviceLockResource, remoteId, undefined, makeLock({ enforced_for_client: false, screen_blanked: true }))
    })
    assert.equal(observed, false, "remote blanked phone must not suspend remote viewer")

    // Local phone blanked (enforced_for_client=true, screen_blanked=true) EVEN WITHOUT PIN LOCK (locked=false).
    await act(async () => {
      store.put(deviceLockResource, localId, undefined, makeLock({ enforced_for_client: true, screen_blanked: true, locked: false }))
    })
    assert.equal(observed, true, "local enforced screen_blanked=true reports blanked even with locked=false")

    // Local phone wakes (screen_blanked=false).
    await act(async () => {
      store.put(deviceLockResource, localId, undefined, makeLock({ enforced_for_client: true, screen_blanked: false, locked: false }))
    })
    assert.equal(observed, false, "waking local screen clears blanked state")
  } finally {
    await act(async () => { root.unmount() })
    dom.window.close()
    ;(globalThis as { window?: unknown }).window = prevWindow
    ;(globalThis as { document?: unknown }).document = prevDoc
    ;(globalThis as { Element?: unknown }).Element = prevElem
  }
})

test("Row 1484: RoomBrowser suspends surfaces when ScreenBlankedContext is true even when unlocked and document is visible, and a put-away window only after a minute", async t => {
  const dom = new JSDOM("<!doctype html><html><body><div id='root'></div></body></html>")
  const prevWindow = globalThis.window
  const prevDoc = globalThis.document
  const prevElem = globalThis.Element
  const prevHTMLElem = globalThis.HTMLElement
  const prevNode = globalThis.Node
  const prevRAF = globalThis.requestAnimationFrame
  const prevCAF = globalThis.cancelAnimationFrame
  ;(globalThis as { window?: unknown }).window = dom.window
  ;(globalThis as { document?: unknown }).document = dom.window.document
  ;(globalThis as { Element?: unknown }).Element = dom.window.Element
  ;(globalThis as { HTMLElement?: unknown }).HTMLElement = dom.window.HTMLElement
  ;(globalThis as { Node?: unknown }).Node = dom.window.Node
  dom.window.Element.prototype.scrollIntoView = () => {}
  ;(globalThis as { requestAnimationFrame?: unknown }).requestAnimationFrame = (cb: FrameRequestCallback) => setTimeout(() => cb(Date.now()), 0) as unknown as number
  ;(globalThis as { cancelAnimationFrame?: unknown }).cancelAnimationFrame = (id: number) => clearTimeout(id)
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

  const sentOps: string[] = []
  const fakeClient = {
    localDaemonProtocolVersion: 1041,
    send: async (req: { KernelBrowser?: { command?: { op?: string } } }) => {
      const op = req?.KernelBrowser?.command?.op ?? "unknown"
      sentOps.push(op)
      if (op === "state" || op === "state_wait") {
        return { KernelBrowser: { result: { state: "running", generation: 1, tabs: [], active_tab_id: null, groups: [] } } }
      }
      return { KernelBrowser: { result: { ok: true } } }
    },
    subscribe: () => () => {},
  }
  const host: RoomBrowserHost = {
    open: () => ({
      client: Promise.resolve(fakeClient as never),
      close: async () => {},
      onDisconnect: () => () => {},
    }),
  } as unknown as RoomBrowserHost

  // From the start: a timer set before could not be stopped after.
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const root = createRoot(dom.window.document.getElementById("root")!)
  const renderWithBlanked = async (blanked: boolean, visible = true) => {
    await act(async () => {
      root.render(
        <ScreenLockedContext.Provider value={false}>
          <ScreenBlankedContext.Provider value={blanked}>
            <RoomBrowser
              host={host}
              kernelId={"k-phone" as KernelId}
              roomId={null}
              ownerScope="person"
              name="Browser"
              agents={[]}
              focused={true}
              visible={visible}
              suspendWhenHidden={true}
            />
          </ScreenBlankedContext.Provider>
        </ScreenLockedContext.Provider>,
      )
    })
  }

  /** The window is on the screen, and its page follows. There are no frames here: the latest moment counts. */
  const shown = async () => { await renderWithBlanked(false, true); await act(async () => { t.mock.timers.tick(120) }) }
  try {
    await renderWithBlanked(false)
    const winBefore = dom.window.document.querySelector(".kernel-browser-window")
    assert.ok(winBefore, "browser window renders")
    assert.equal(winBefore.getAttribute("data-suspended"), null, "browser surfaces are active while screen is on")

    await renderWithBlanked(true)
    const winBlanked = dom.window.document.querySelector(".kernel-browser-window")
    assert.ok(winBlanked, "browser window remains mounted for instant wake")
    assert.equal(winBlanked.getAttribute("data-suspended"), "true", "browser surfaces suspend immediately when screen_blanked=true even if screenLocked=false")

    await renderWithBlanked(false)
    const winAwake = dom.window.document.querySelector(".kernel-browser-window")
    assert.equal(winAwake?.getAttribute("data-suspended"), null, "browser surfaces resume immediately when screen wakes")

    const suspended = () => dom.window.document.querySelector(".kernel-browser-window")?.getAttribute("data-suspended") ?? null
    await renderWithBlanked(false, false)
    await act(async () => { t.mock.timers.tick(30_000) })
    assert.equal(suspended(), null, "going home and back finds the page as it was")
    await renderWithBlanked(false, true)
    await renderWithBlanked(false, false)
    await act(async () => { t.mock.timers.tick(59_000) })
    assert.equal(suspended(), null, "each hide has its own minute")
    await act(async () => { t.mock.timers.tick(1_000) })
    assert.equal(suspended(), "true", "a window put away for a minute gives its page up")
    await shown()
    assert.equal(suspended(), null, "it comes back when it is shown, after its window")
    dom.window.document.documentElement.dataset.batteryMode = "saving"
    await renderWithBlanked(false, false)
    await act(async () => { t.mock.timers.tick(1) })
    assert.equal(suspended(), "true", "battery saving gives the page up with the window")
    const saving = async (on: boolean) => { await act(async () => { dom.window.document.documentElement.dataset.batteryMode = on ? "saving" : "normal"; await Promise.resolve() }) }
    await saving(false)
    await shown()
    await renderWithBlanked(false, false)
    assert.equal(suspended(), null)
    await renderWithBlanked(true, false)
    assert.equal(suspended(), "true")
    await renderWithBlanked(false, false)
    assert.equal(suspended(), "true", "a page put away before the screen went dark is not built again behind the Desk")
    await shown()
    await renderWithBlanked(false, false)
    assert.equal(suspended(), null)
    await saving(true)
    assert.equal(suspended(), "true", "battery saving switched on within the minute ends it")
    await saving(false)
    assert.equal(suspended(), "true")
  } finally {
    await act(async () => { root.unmount() })
    t.mock.timers.reset()
    dom.window.close()
    ;(globalThis as { window?: unknown }).window = prevWindow
    ;(globalThis as { document?: unknown }).document = prevDoc
    ;(globalThis as { Element?: unknown }).Element = prevElem
    ;(globalThis as { HTMLElement?: unknown }).HTMLElement = prevHTMLElem
    ;(globalThis as { Node?: unknown }).Node = prevNode
    ;(globalThis as { requestAnimationFrame?: unknown }).requestAnimationFrame = prevRAF
    ;(globalThis as { cancelAnimationFrame?: unknown }).cancelAnimationFrame = prevCAF
  }
})
