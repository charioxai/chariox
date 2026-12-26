// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef, useState } from "react"
import { createRoot } from "react-dom/client"
import type { ClientStorage } from "@chariox/terminal-domain"
import PhoneFloatingWindow from "./phone-floating-window.js"
import { Overlay } from "./overlay.js"
import { AgentsPanelSlot, type AgentsPanelState } from "./agents-panel-slot.js"
import { useMenuKeys } from "./use-choice-menu.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { useOverviewSwipeClose } from "./use-overview-swipe-close.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true, HTMLElement: window.HTMLElement })

const memoryStorage: ClientStorage = {
  read: () => undefined,
  write: () => ({ saved: true }),
}

function makePointer(win: Window & typeof globalThis, type: string, x: number, y: number, pointerType = "touch", pointerId = 1) {
  const ev = new win.Event(type, { bubbles: true, cancelable: true })
  Object.assign(ev, { pointerId, pointerType, isPrimary: true, button: 0, clientX: x, clientY: y })
  return ev
}

function makeTouch(win: Window & typeof globalThis, type: string, target: EventTarget, x: number, y: number, cancelable: boolean, id = 1) {
  const touch = { identifier: id, clientX: x, clientY: y, target }
  const ev = new win.Event(type, { bubbles: true, cancelable })
  Object.assign(ev, {
    touches: type === "touchend" || type === "touchcancel" ? [] : [touch],
    changedTouches: [touch],
  })
  return ev
}

function makeMouse(win: Window & typeof globalThis, type: string, x: number, y: number) {
  return new win.MouseEvent(type, { bubbles: true, cancelable: true, button: 0, detail: 1, clientX: x, clientY: y })
}

/**
 * Simulates Chromium's real touch tap event sequence on a target sitting above `underneath`:
 * pointerdown -> touchstart -> pointerup -> touchend -> (unless touchstart or touchend was
 * defaultPrevented) compatibility mousedown -> mouseup -> click hit-tested against whichever
 * element is still mounted at the tap coordinates.
 */
async function simulateTouchTap(
  win: Window & typeof globalThis,
  topTarget: () => HTMLElement | null,
  underneath: HTMLElement,
  opts: { readonly x?: number; readonly y?: number; readonly cancelable?: boolean } = {},
) {
  const x = opts.x ?? 40, y = opts.y ?? 40, cancelable = opts.cancelable ?? true
  const initial = topTarget()
  assert.ok(initial, "expected top target to be mounted before tap")
  let touchStartPrevented = false
  let touchEndPrevented = false
  let mountedAfterPointerDown = false
  let mountedAfterPointerUp = false

  await act(async () => {
    initial.dispatchEvent(makePointer(win, "pointerdown", x, y, "touch"))
  })
  mountedAfterPointerDown = initial.isConnected && Boolean(topTarget())

  await act(async () => {
    const ts = makeTouch(win, "touchstart", initial, x, y, cancelable)
    initial.dispatchEvent(ts)
    touchStartPrevented = ts.defaultPrevented
  })

  await act(async () => {
    const upTarget = initial.isConnected ? initial : underneath
    upTarget.dispatchEvent(makePointer(win, "pointerup", x, y, "touch"))
  })
  mountedAfterPointerUp = initial.isConnected && Boolean(topTarget())

  await act(async () => {
    const te = makeTouch(win, "touchend", initial, x, y, cancelable)
    initial.dispatchEvent(te)
    touchEndPrevented = te.defaultPrevented
  })

  // Chromium synthesizes compatibility mouse/click events unless touchstart or touchend was prevented.
  if (!touchStartPrevented && !touchEndPrevented) {
    await act(async () => {
      const hitDown = topTarget() ?? underneath
      hitDown.dispatchEvent(makeMouse(win, "mousedown", x, y))
      const hitUp = topTarget() ?? underneath
      hitUp.dispatchEvent(makeMouse(win, "mouseup", x, y))
      const hitClick = topTarget() ?? underneath
      hitClick.dispatchEvent(makeMouse(win, "click", x, y))
    })
  }

  return { touchStartPrevented, touchEndPrevented, mountedAfterPointerDown, mountedAfterPointerUp }
}

test("Row 2278: PhoneFloatingWindow Close X never taps through to Calendar on non-cancelable or cancelable touch", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell variant-a"></div>`
  document.body.append(host)
  const mountNode = host.querySelector(".shell")!
  const root = createRoot(mountNode)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let closes = 0, calOpens = 0
  let reopen: (() => void) | null = null
  function Harness() {
    const [open, setOpen] = useState(true)
    reopen = () => setOpen(true)
    return <>
      <button type="button" id="cal" onClick={() => { calOpens++ }}>Calendar</button>
      {open && (
        <PhoneFloatingWindow
          name="assistant"
          storage={memoryStorage}
          className="phone-assistant"
          label="Assistant"
          openSequence={1}
          onClose={() => { closes++; setOpen(false) }}
          labels={{ close: "Close assistant", maximize: "Maximize", shrink: "Shrink", show: "Show" }}
          title={() => <button type="button">Assistant</button>}
          contentClassName="assistant-thread"
          contentKey="a1"
        >
          {() => <p>Hi</p>}
        </PhoneFloatingWindow>
      )}
    </>
  }

  await act(async () => root.render(<Harness />))
  const cal = mountNode.querySelector<HTMLButtonElement>("#cal")!
  const closeBtn = () => mountNode.querySelector<HTMLButtonElement>('button[aria-label="Close assistant"]')

  // 1) Non-cancelable touch tap (compositor fling / async touch): must stay mounted past pointerup & touchend so compatibility click hits X, not Calendar.
  const nc = await simulateTouchTap(window, closeBtn, cal, { cancelable: false })
  assert.equal(nc.mountedAfterPointerUp, true, "panel must stay mounted through pointerup")
  assert.equal(closes, 1, "Close X must still close on compatibility click")
  assert.equal(calOpens, 0, "Calendar behind Close X must never open on non-cancelable touch")

  // 2) Cancelable touch tap: must not block touchstart, must stay mounted past pointerup, and close at touchend with preventDefault.
  await act(async () => { reopen?.() })
  assert.ok(closeBtn())
  const c = await simulateTouchTap(window, closeBtn, cal, { cancelable: true })
  assert.equal(c.touchStartPrevented, false, "header must not call preventDefault on touchstart")
  assert.equal(c.mountedAfterPointerUp, true, "panel must stay mounted through pointerup")
  assert.equal(c.touchEndPrevented, true, "cancelable touchend must prevent compatibility click before closing")
  assert.equal(closes, 2, "Close X must close once on cancelable touch")
  assert.equal(calOpens, 0, "Calendar behind Close X must never open on cancelable touch")
})

test("Row 2278: Overlay backdrop absorbs the full touch gesture and never taps through to Calendar", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell variant-a"></div>`
  document.body.append(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const root = createRoot(shellEl)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let closes = 0, calOpens = 0
  function Harness() {
    const [open, setOpen] = useState(true)
    return <>
      <button type="button" id="cal" onClick={() => { calOpens++ }}>Calendar</button>
      {open && (
        <Overlay label="Popup" className="app-popup" host={shellEl} onClose={() => { closes++; setOpen(false) }}>
          <div>Body</div>
        </Overlay>
      )}
    </>
  }

  await act(async () => root.render(<Harness />))
  const cal = shellEl.querySelector<HTMLButtonElement>("#cal")!
  const backdrop = () => shellEl.querySelector<HTMLElement>(".shell-overlay")

  const res = await simulateTouchTap(window, backdrop, cal, { cancelable: false })
  assert.equal(res.mountedAfterPointerDown, true, "Overlay must not unmount on pointerdown")
  assert.equal(res.mountedAfterPointerUp, true, "Overlay must stay mounted through pointerup")
  assert.equal(closes, 1, "Overlay must close on backdrop click")
  assert.equal(calOpens, 0, "Calendar behind Overlay backdrop must never open")
})

test("Row 2278: AgentsPanelSlot compact backdrop absorbs the full touch gesture without tapping through", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell variant-a"></div>`
  document.body.append(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const root = createRoot(shellEl)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let closes = 0, calOpens = 0
  function Harness() {
    const [open, setOpen] = useState(true)
    const startRef = useRef<HTMLButtonElement>(null)
    const panel: AgentsPanelState = {
      open,
      preferences: { pinned: false, width: "compact" },
      beside: false,
      toggle: () => setOpen(v => !v),
      setOpen,
      controls: { phone: {} as never, width: "compact", pinned: false, setWidth: () => {}, setPinned: () => {}, close: () => { closes++; setOpen(false) } },
    }
    return <>
      <button type="button" id="cal" onClick={() => { calOpens++ }}>Calendar</button>
      <button ref={startRef} type="button" id="start">Start</button>
      <AgentsPanelSlot panel={panel} start={() => startRef.current} compact>
        {() => <div>Agents</div>}
      </AgentsPanelSlot>
    </>
  }

  await act(async () => root.render(<Harness />))
  const cal = shellEl.querySelector<HTMLButtonElement>("#cal")!
  const backdrop = () => shellEl.querySelector<HTMLElement>(".phone-agents-backdrop")

  const res = await simulateTouchTap(window, backdrop, cal, { cancelable: false })
  assert.equal(res.mountedAfterPointerDown, true, "AgentsPanelSlot must not unmount backdrop on pointerdown")
  assert.equal(closes, 1, "AgentsPanelSlot must close on backdrop click")
  assert.equal(calOpens, 0, "Calendar behind AgentsPanelSlot backdrop must never open")
})

test("Row 2278: useMenuKeys outside touch tap over fast-touch-tap Calendar tile closes menu without opening Calendar", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell variant-a"></div>`
  document.body.append(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const root = createRoot(shellEl)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let closes = 0, calOpens = 0
  let reopen: (() => void) | null = null
  function Menu({ anchor, onClose }: { anchor: HTMLElement; onClose: () => void }) {
    const ref = useRef<HTMLDivElement>(null)
    useMenuKeys(anchor, ref, onClose)
    return <div ref={ref} role="menu"><button type="button">Item</button></div>
  }
  function Harness() {
    const [open, setOpen] = useState(true)
    const [anchor, setAnchor] = useState<HTMLButtonElement | null>(null)
    const gridRef = useRef<HTMLDivElement>(null)
    reopen = () => setOpen(true)
    useFastTouchTap(gridRef, true, ".desktop-app-tile")
    return <>
      <div ref={gridRef} className="desktop-icon-grid">
        <div id="cal" className="desktop-tile desktop-app-tile" role="button" tabIndex={0} onClick={() => { calOpens++ }}>Calendar</div>
      </div>
      <button ref={setAnchor} type="button" id="anchor">Menu</button>
      {open && anchor && <Menu anchor={anchor} onClose={() => { closes++; setOpen(false) }} />}
    </>
  }

  await act(async () => root.render(<Harness />))
  const cal = shellEl.querySelector<HTMLElement>("#cal")!
  const menu = () => shellEl.querySelector<HTMLElement>('[role="menu"]')

  // 1) Cancelable outside touch tap on Calendar tile (which has useFastTouchTap!):
  await act(async () => {
    cal.dispatchEvent(makePointer(window, "pointerdown", 40, 40, "touch"))
  })
  assert.ok(menu(), "menu must stay mounted on pointerdown")
  await act(async () => {
    cal.dispatchEvent(makeTouch(window, "touchstart", cal, 40, 40, true))
    cal.dispatchEvent(makePointer(window, "pointerup", 40, 40, "touch"))
    const te = makeTouch(window, "touchend", cal, 40, 40, true)
    cal.dispatchEvent(te)
    assert.equal(te.defaultPrevented, true, "outside touch tap must cancel compatibility click on touchend")
  })
  assert.equal(menu(), null, "menu must close at touchend")
  assert.equal(closes, 1)
  assert.equal(calOpens, 0, "Calendar tile with useFastTouchTap must never open on menu-dismiss touch")

  // 2) Non-cancelable outside touch tap on Calendar tile: closes on click capture without opening Calendar.
  await act(async () => { reopen?.() })
  assert.ok(menu())
  await act(async () => {
    cal.dispatchEvent(makePointer(window, "pointerdown", 40, 40, "touch"))
    cal.dispatchEvent(makeTouch(window, "touchstart", cal, 40, 40, false))
    cal.dispatchEvent(makePointer(window, "pointerup", 40, 40, "touch"))
    cal.dispatchEvent(makeTouch(window, "touchend", cal, 40, 40, false))
  })
  assert.ok(menu(), "menu must stay open on non-cancelable touchend until click")
  await act(async () => {
    cal.dispatchEvent(makeMouse(window, "mousedown", 40, 40))
    cal.dispatchEvent(makeMouse(window, "mouseup", 40, 40))
    cal.dispatchEvent(makeMouse(window, "click", 40, 40))
  })
  assert.equal(menu(), null, "menu must close at click")
  assert.equal(closes, 2)
  assert.equal(calOpens, 0, "Calendar must never open on non-cancelable outside touch tap")
})

test("Row 2278: useOverviewSwipeClose does not dismiss outside on non-cancelable touchend", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let outsideCount = 0
  function Harness() {
    const surfaceRef = useRef<HTMLDivElement>(null)
    const trackRef = useRef<HTMLDivElement>(null)
    const swallowedRef = useRef(false)
    useOverviewSwipeClose(surfaceRef, trackRef, () => {}, () => { outsideCount++ }, swallowedRef)
    return <div ref={surfaceRef} className="phone-switcher-layer"><div ref={trackRef} className="phone-cards" /></div>
  }

  await act(async () => root.render(<Harness />))
  const surface = host.querySelector<HTMLElement>(".phone-switcher-layer")!

  await act(async () => {
    surface.dispatchEvent(makeTouch(window, "touchstart", surface, 40, 40, false))
    surface.dispatchEvent(makeTouch(window, "touchend", surface, 40, 40, false))
  })
  assert.equal(outsideCount, 0, "non-cancelable touchend must leave dismissal to compatibility click")
})

test("Row 2278: sibling useOutsidePressDismiss menus both close on outside touch without activating Calendar behind them", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell variant-a"></div>`
  document.body.append(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const root = createRoot(shellEl)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let closedA = 0, closedB = 0, calOpens = 0
  function Menu({ id, anchor, onClose }: { id: string; anchor: HTMLElement; onClose: () => void }) {
    const ref = useRef<HTMLDivElement>(null)
    useMenuKeys(anchor, ref, onClose)
    return <div ref={ref} role="menu" data-menu-id={id}><button type="button">Item {id}</button></div>
  }
  function Harness() {
    const [openA, setOpenA] = useState(true)
    const [openB, setOpenB] = useState(true)
    const [anchorA, setAnchorA] = useState<HTMLButtonElement | null>(null)
    const [anchorB, setAnchorB] = useState<HTMLButtonElement | null>(null)
    const gridRef = useRef<HTMLDivElement>(null)
    useFastTouchTap(gridRef, true, ".desktop-app-tile")
    return <>
      <div ref={gridRef} className="desktop-icon-grid">
        <div id="cal" className="desktop-tile desktop-app-tile" role="button" tabIndex={0} onClick={() => { calOpens++ }}>Calendar</div>
      </div>
      <button ref={setAnchorA} type="button">A</button>
      <button ref={setAnchorB} type="button">B</button>
      {openA && anchorA && <Menu id="a" anchor={anchorA} onClose={() => { closedA++; setOpenA(false) }} />}
      {openB && anchorB && <Menu id="b" anchor={anchorB} onClose={() => { closedB++; setOpenB(false) }} />}
    </>
  }

  await act(async () => root.render(<Harness />))
  const cal = shellEl.querySelector<HTMLElement>("#cal")!
  assert.ok(shellEl.querySelector('[data-menu-id="a"]'))
  assert.ok(shellEl.querySelector('[data-menu-id="b"]'))

  await act(async () => {
    cal.dispatchEvent(makePointer(window, "pointerdown", 40, 40, "touch"))
    cal.dispatchEvent(makeTouch(window, "touchstart", cal, 40, 40, true))
    cal.dispatchEvent(makePointer(window, "pointerup", 40, 40, "touch"))
    const te = makeTouch(window, "touchend", cal, 40, 40, true)
    cal.dispatchEvent(te)
    assert.equal(te.defaultPrevented, true)
  })
  assert.equal(closedA, 1, "first open menu must close")
  assert.equal(closedB, 1, "sibling open menu must also close, not be stranded by stopImmediatePropagation")
  assert.equal(shellEl.querySelector('[data-menu-id="a"]'), null)
  assert.equal(shellEl.querySelector('[data-menu-id="b"]'), null)
  assert.equal(calOpens, 0, "Calendar tile behind sibling menus must never open")
})

test("Row 2278: stale outside press never hijacks a subsequent keyboard click inside the menu", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell variant-a"></div>`
  document.body.append(host)
  const shellEl = host.querySelector<HTMLElement>(".shell")!
  const root = createRoot(shellEl)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  let closes = 0, itemClicks = 0
  function Menu({ anchor, onClose }: { anchor: HTMLElement; onClose: () => void }) {
    const ref = useRef<HTMLDivElement>(null)
    useMenuKeys(anchor, ref, onClose)
    return <div ref={ref} role="menu"><button type="button" id="menu-item" onClick={() => { itemClicks++ }}>Choose</button></div>
  }
  function Harness() {
    const [open, setOpen] = useState(true)
    const [anchor, setAnchor] = useState<HTMLButtonElement | null>(null)
    return <>
      <div id="outside">Outside</div>
      <button ref={setAnchor} type="button">Anchor</button>
      {open && anchor && <Menu anchor={anchor} onClose={() => { closes++; setOpen(false) }} />}
    </>
  }

  await act(async () => root.render(<Harness />))
  const outside = shellEl.querySelector<HTMLElement>("#outside")!
  const item = shellEl.querySelector<HTMLButtonElement>("#menu-item")!

  // Outside press whose non-cancelable touchend emits no compatibility click leaves press pending.
  await act(async () => {
    outside.dispatchEvent(makePointer(window, "pointerdown", 40, 40, "touch"))
    outside.dispatchEvent(makeTouch(window, "touchstart", outside, 40, 40, false))
    outside.dispatchEvent(makePointer(window, "pointerup", 40, 40, "touch"))
    outside.dispatchEvent(makeTouch(window, "touchend", outside, 40, 40, false))
  })
  assert.equal(closes, 0)

  // Keyboard/programmatic click (detail === 0) on an item inside the menu must activate it, not dismiss or swallow it.
  await act(async () => {
    item.dispatchEvent(new window.MouseEvent("click", { bubbles: true, cancelable: true, detail: 0 }))
  })
  assert.equal(itemClicks, 1, "keyboard click inside menu must reach the menu item")
  assert.equal(closes, 0, "stale outside press must not dismiss the menu on an inside keyboard click")
})
