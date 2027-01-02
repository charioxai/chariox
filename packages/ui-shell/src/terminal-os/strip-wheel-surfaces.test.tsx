// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useState, type ReactNode } from "react"
import { createRoot } from "react-dom/client"
import { phoneMediaQuery } from "@chariox/terminal-os-model"
import { PaneStrip } from "./pane-strip.js"
import { useRoomStrip } from "./use-room-strip.js"

Object.assign(globalThis, {
  IS_REACT_ACT_ENVIRONMENT: true,
  MutationObserver: window.MutationObserver,
})

const agents = ["agent-1", "agent-2", "agent-3", "agent-4", "agent-5"]

function defineProp(t: TestContext, target: object, name: string, descriptor: PropertyDescriptor) {
  const before = Object.getOwnPropertyDescriptor(target, name)
  Object.defineProperty(target, name, { configurable: true, ...descriptor })
  t.after(() => {
    if (before) Object.defineProperty(target, name, before)
    else Reflect.deleteProperty(target, name)
  })
}

function makeWheel(
  win: Window,
  opts: { readonly deltaX?: number; readonly deltaY?: number; readonly deltaMode?: number; readonly shiftKey?: boolean; readonly at: number },
): WheelEvent {
  const WheelCtor = (win as unknown as { WheelEvent: typeof WheelEvent }).WheelEvent
  const event = new WheelCtor("wheel", {
    bubbles: true,
    cancelable: true,
    deltaX: opts.deltaX ?? 0,
    deltaY: opts.deltaY ?? 0,
    deltaMode: opts.deltaMode ?? 0,
    shiftKey: opts.shiftKey ?? false,
  })
  Object.defineProperty(event, "timeStamp", { configurable: true, value: opts.at })
  return event
}

function swipeFrames(startAt: number, direction: -1 | 1, active: readonly number[] = [35, 55, 65, 55], tail = [34, 20, 10, 5, 3]): Array<{ readonly at: number; readonly dx: number; readonly dy: number }> {
  const out: Array<{ readonly at: number; readonly dx: number; readonly dy: number }> = []
  let at = startAt
  for (const mag of active) {
    out.push({ at, dx: direction * mag, dy: 1 })
    at += 16
  }
  for (const mag of tail) {
    out.push({ at, dx: direction * mag, dy: 0 })
    at += mag > 10 ? 16 : 32
  }
  return out
}

async function mountStrip(t: TestContext, renderBody: (agentId: string) => ReactNode, roomAgents: readonly string[] = agents) {
  defineProp(t, window, "matchMedia", { value: (query: string) => ({ matches: false && query === phoneMediaQuery, addEventListener() {}, removeEventListener() {} }) })
  defineProp(t, window, "ResizeObserver", {
    value: class {
      private cb: ResizeObserverCallback
      constructor(cb: ResizeObserverCallback) { this.cb = cb }
      observe(target: Element) {
        queueMicrotask(() => {
          this.cb([{ target, contentRect: { width: 560, height: 720 } } as ResizeObserverEntry], this as unknown as ResizeObserver)
        })
      }
      unobserve() {}
      disconnect() {}
    },
  })
  defineProp(t, window.HTMLElement.prototype, "offsetWidth", { get: () => 560 })
  defineProp(t, window.HTMLElement.prototype, "clientWidth", { get: () => 560 })
  defineProp(t, window.HTMLElement.prototype, "clientHeight", { get: () => 720 })
  defineProp(t, window.HTMLElement.prototype, "scrollTo", {
    value(this: HTMLElement, x: number | ScrollToOptions, y?: number) {
      if (typeof x === "number") { this.scrollLeft = x; this.scrollTop = y ?? 0 }
      else if (x) { if (typeof x.left === "number") this.scrollLeft = x.left; if (typeof x.top === "number") this.scrollTop = x.top }
    },
  })

  const selectedLog: string[] = []
  let currentSelected = roomAgents[0]!
  function Room() {
    const [selected, setSelected] = useState(roomAgents[0]!)
    currentSelected = selected
    const strip = useRoomStrip({
      storage: null,
      principal: null,
      kernelId: "k",
      roomId: "r-wheel",
      agents: roomAgents,
      ready: true,
      selected,
      select: id => {
        selectedLog.push(id)
        setSelected(id)
      },
    })
    return (
      <div className="terminal-os">
        <PaneStrip
          strip={strip}
          agents={roomAgents}
          ready
          label="Agents"
          overviewAgents={new Map()}
          renderPane={id => <article data-of={id}>{renderBody(id)}</article>}
        />
      </div>
    )
  }

  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<Room />))

  return {
    host,
    selected: () => currentSelected,
    selectedLog,
  }
}

test("Row 3289: consecutive horizontal swipes and back-and-forth over text switch panes without waiting, while vertical scroll stays native", async t => {
  const room = await mountStrip(t, id => <div className="pane-text" data-text={id}>Conversation of {id}</div>)

  // Three quick consecutive swipes right spaced 220ms apart (during decaying run-out) -> agent-1 -> agent-2 -> agent-3 -> agent-4.
  const target1 = room.host.querySelector<HTMLElement>('[data-text="agent-1"]')!
  for (const startAt of [0, 220, 440]) {
    for (const frame of swipeFrames(startAt, 1)) {
      await act(async () => {
        target1.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
      })
    }
  }
  assert.equal(room.selected(), "agent-4")
  assert.deepEqual(room.selectedLog, ["agent-2", "agent-3", "agent-4"])

  // Immediate reverse swipe left -> agent-3.
  for (const frame of swipeFrames(580, -1)) {
    await act(async () => {
      target1.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(room.selected(), "agent-3")

  // Ordinary vertical mouse wheel (deltaY = 120) must NOT preventDefault and must NOT switch panes.
  let prevented = false
  await act(async () => {
    const ev = makeWheel(window, { deltaX: 0, deltaY: 120, at: 660 })
    target1.dispatchEvent(ev)
    prevented = ev.defaultPrevented
  })
  assert.equal(prevented, false)
  assert.equal(room.selected(), "agent-3")
})

test("Row 3289: rapid Shift + wheel discrete clicks (55-119ms) switch one pane per click while 30ms bounce is ignored", async t => {
  const room = await mountStrip(t, id => <div className="pane-text" data-text={id}>Conversation of {id}</div>)
  const target = room.host.querySelector<HTMLElement>('[data-text="agent-1"]')!
  for (const at of [0, 30, 100, 180, 260]) {
    await act(async () => {
      target.dispatchEvent(makeWheel(window, { deltaX: 0, deltaY: 120, shiftKey: true, at }))
    })
  }
  assert.equal(room.selected(), "agent-5")
  assert.deepEqual(room.selectedLog, ["agent-2", "agent-3", "agent-4", "agent-5"])
})

test("Row 3289: real 150ms and 350ms main-thread stalls mid-run-out never double-switch, while a real 350ms pause on an alive page switches cleanly", async t => {
  const busyFreeze = (ms: number) => {
    const start = window.performance.now()
    while (window.performance.now() - start < ms) { /* intentionally block the main thread */ }
  }

  for (const stallMs of [150, 350]) {
    const room = await mountStrip(t, id => <div className="pane-text" data-text={id}>Conversation of {id}</div>)
    const target = room.host.querySelector<HTMLElement>('[data-text="agent-1"]')!
    const t0 = window.performance.now()
    for (const [offset, dx] of [[0, 45], [16, 60], [32, 65]] as const) {
      await act(async () => {
        target.dispatchEvent(makeWheel(window, { deltaX: dx, deltaY: 1, at: t0 + offset }))
      })
    }
    assert.equal(room.selected(), "agent-2", `first swipe before ${stallMs}ms stall switches once`)

    // Real page stall: block the JS thread so zero animation frames run during the stall.
    busyFreeze(stallMs)

    const afterStall = window.performance.now()
    for (const [i, dx] of [46, 38, 30, 24, 18, 12].entries()) {
      await act(async () => {
        target.dispatchEvent(makeWheel(window, { deltaX: dx, deltaY: 0, at: afterStall + i * 16 }))
      })
    }
    assert.equal(room.selected(), "agent-2", `decaying run-out after real ${stallMs}ms page stall must not switch a second pane`)
    assert.deepEqual(room.selectedLog, ["agent-2"])
  }

  // Contrast: page stays alive (animation frames run during a 350ms pause) -> crisp second flick switches cleanly.
  const aliveRoom = await mountStrip(t, id => <div className="pane-text" data-text={id}>Conversation of {id}</div>)
  const aliveTarget = aliveRoom.host.querySelector<HTMLElement>('[data-text="agent-1"]')!
  const tStart = window.performance.now()
  for (const [i, dx] of [70, 60, 50, 35].entries()) {
    await act(async () => {
      aliveTarget.dispatchEvent(makeWheel(window, { deltaX: dx, deltaY: 1, at: tStart + i * 16 }))
    })
  }
  assert.equal(aliveRoom.selected(), "agent-2")
  await new Promise(resolve => setTimeout(resolve, 350))
  const tSecond = window.performance.now()
  for (const [i, dx] of [70, 60, 50, 35].entries()) {
    await act(async () => {
      aliveTarget.dispatchEvent(makeWheel(window, { deltaX: dx, deltaY: 1, at: tSecond + i * 16 }))
    })
  }
  assert.equal(aliveRoom.selected(), "agent-3", "second flick after a real 350ms pause on an alive page switches to agent-3")
  assert.deepEqual(aliveRoom.selectedLog, ["agent-2", "agent-3"])
})

test("Row 3289: wide code block still blocks horizontal pane switching (Row 1258 preserved)", async t => {
  const room = await mountStrip(t, id =>
    id === "agent-1"
      ? <pre data-wide-code style={{ overflowX: "auto" }}>{"x".repeat(200)}</pre>
      : <div data-text={id}>{id}</div>,
  )
  const code = room.host.querySelector<HTMLElement>("[data-wide-code]")!
  Object.defineProperty(code, "scrollWidth", { configurable: true, get: () => 1200 })
  Object.defineProperty(code, "clientWidth", { configurable: true, get: () => 400 })
  for (const frame of swipeFrames(0, 1)) {
    await act(async () => {
      code.dispatchEvent(makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at }))
    })
  }
  assert.equal(room.selected(), "agent-1", "wide code block must still block horizontal pane switching")
})

test("Row 3289: 1-pane Room leaves horizontal wheel completely unswallowed", async t => {
  const room = await mountStrip(t, id => <div className="pane-text" data-text={id}>{id}</div>, ["agent-1"])
  const target = room.host.querySelector<HTMLElement>('[data-text="agent-1"]')!
  let preventedCount = 0
  for (const frame of swipeFrames(0, 1)) {
    await act(async () => {
      const ev = makeWheel(window, { deltaX: frame.dx, deltaY: frame.dy, at: frame.at })
      target.dispatchEvent(ev)
      if (ev.defaultPrevented) preventedCount += 1
    })
  }
  assert.equal(room.selected(), "agent-1")
  assert.equal(preventedCount, 0, "1-pane Room must not preventDefault horizontal wheel events")
})
