// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import { usePaneScroll } from "./use-pane-scroll.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

interface LayoutModel {
  paneTop: number
  clientWidth: number
  clientHeight: number
  paddingTop: number
  paddingBottom: number
  turnOffsetTop: number
  turnHeight: number
}

function box(top: number, width: number, height: number): DOMRect {
  return {
    x: 0,
    y: top,
    top,
    left: 0,
    width,
    height,
    right: width,
    bottom: top + height,
    toJSON: () => ({ x: 0, y: top, top, left: 0, width, height, right: width, bottom: top + height }),
  }
}

function installFrameStub(t: TestContext) {
  const view = document.defaultView as Window & {
    requestAnimationFrame?: (cb: FrameRequestCallback) => number
    cancelAnimationFrame?: (id: number) => void
  }
  const prevRaf = view.requestAnimationFrame
  const prevCancel = view.cancelAnimationFrame
  let nextId = 1
  const queue = new Map<number, FrameRequestCallback>()
  view.requestAnimationFrame = cb => {
    const id = nextId++
    queue.set(id, cb)
    return id
  }
  view.cancelAnimationFrame = id => { queue.delete(id) }
  t.after(() => {
    view.requestAnimationFrame = prevRaf
    view.cancelAnimationFrame = prevCancel
  })
  return {
    flush: () => {
      const pending = [...queue.values()]
      queue.clear()
      for (const cb of pending) cb(0)
    },
  }
}

interface PaneController {
  readonly layout: LayoutModel
  scrollTop: number
  pane: HTMLDivElement | null
  attachPane: (node: HTMLDivElement | null) => void
  attachTurn: (node: HTMLElement | null) => void
  attachPrompt: (node: HTMLElement | null) => void
}

function createPaneController(layout: LayoutModel): PaneController {
  const ctrl: PaneController = {
    layout,
    scrollTop: 0,
    pane: null,
    attachPane(node) {
      if (!node || node === ctrl.pane) return
      ctrl.pane = node
      const reserveHeight = () => {
        const reserve = node.querySelector<HTMLElement>(".ap-reserve")
        return Number.parseFloat(reserve?.style.height || "0") || 0
      }
      Object.defineProperty(node, "clientWidth", { configurable: true, get: () => ctrl.layout.clientWidth })
      Object.defineProperty(node, "clientHeight", { configurable: true, get: () => ctrl.layout.clientHeight })
      Object.defineProperty(node, "scrollHeight", {
        configurable: true,
        get: () => {
          const turn = node.querySelector(".ap-turn")
          if (!turn) return ctrl.layout.clientHeight
          const content = ctrl.layout.turnOffsetTop + ctrl.layout.turnHeight + reserveHeight() + ctrl.layout.paddingBottom
          return Math.max(ctrl.layout.clientHeight, content)
        },
      })
      Object.defineProperty(node, "scrollTop", {
        configurable: true,
        get: () => ctrl.scrollTop,
        set: (value: number) => {
          const max = Math.max(0, node.scrollHeight - node.clientHeight)
          ctrl.scrollTop = Math.max(0, Math.min(Number(value) || 0, max))
        },
      })
      node.scrollTo = ((arg?: ScrollToOptions | number, y?: number) => {
        const top = typeof arg === "number" ? (y ?? 0) : (arg?.top ?? 0)
        node.scrollTop = top
      }) as HTMLElement["scrollTo"]
      node.style.paddingTop = `${ctrl.layout.paddingTop}px`
      node.style.paddingBottom = `${ctrl.layout.paddingBottom}px`
      node.getBoundingClientRect = () => box(ctrl.layout.paneTop, ctrl.layout.clientWidth, ctrl.layout.clientHeight)
    },
    attachTurn(node) {
      if (!node) return
      Object.defineProperty(node, "offsetHeight", { configurable: true, get: () => ctrl.layout.turnHeight })
      node.getBoundingClientRect = () => box(ctrl.layout.paneTop + ctrl.layout.turnOffsetTop - ctrl.scrollTop, ctrl.layout.clientWidth, ctrl.layout.turnHeight)
    },
    attachPrompt(node) {
      if (!node) return
      node.getBoundingClientRect = () => box(ctrl.layout.paneTop + ctrl.layout.turnOffsetTop + 8 - ctrl.scrollTop, ctrl.layout.clientWidth, Math.min(ctrl.layout.turnHeight, 44))
    },
  }
  return ctrl
}

function Harness(props: {
  readonly revision: string
  readonly turnId: string | undefined
  readonly live: boolean
  readonly onlyTurn: boolean
  readonly showPrompt: boolean
  readonly ctrl: PaneController
}) {
  const area = useRef<HTMLDivElement | null>(null)
  const follow = usePaneScroll(area, props.revision, props.turnId, props.live, props.revision, props.onlyTurn)
  return (
    <div
      ref={node => { area.current = node; props.ctrl.attachPane(node) }}
      className="agent-terminal ap"
      {...follow.events}
    >
      <p className="ap-start">Start of conversation</p>
      {props.turnId ? (
        <article ref={props.ctrl.attachTurn} className="ap-turn live latest" data-turn-id={props.turnId}>
          {props.showPrompt ? <div ref={props.ctrl.attachPrompt} className="pane-transcript-prompt" data-turn-prompt>First message</div> : null}
        </article>
      ) : null}
      <div className="ap-reserve" aria-hidden="true" />
    </div>
  )
}

test("Row 1647: first message stays unclipped when prompt renders after turn opens and pane resizes after 2s", async t => {
  const frames = installFrameStub(t)
  const realNow = Date.now
  let now = 1_000_000
  Date.now = () => now
  t.after(() => { Date.now = realNow })

  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })

  const ctrl = createPaneController({
    paneTop: 112,
    clientWidth: 1000,
    clientHeight: 657,
    paddingTop: 4,
    paddingBottom: 12,
    turnOffsetTop: 46,
    turnHeight: 116,
  })

  // 1. Empty new conversation: wasAtEnd becomes true.
  await act(async () => {
    root.render(<Harness revision="r0" turnId={undefined} live={false} onlyTurn={false} showPrompt={false} ctrl={ctrl} />)
    frames.flush()
  })

  // 2. First turn opens before [data-turn-prompt] is mounted (exact live sequence).
  await act(async () => {
    root.render(<Harness revision="r1" turnId="turn-1" live={true} onlyTurn={true} showPrompt={false} ctrl={ctrl} />)
    frames.flush()
  })

  // 3. Prompt mounts near top of pane (turnOffsetTop = 46 < clientHeight / 3).
  await act(async () => {
    root.render(<Harness revision="r2" turnId="turn-1" live={true} onlyTurn={true} showPrompt={true} ctrl={ctrl} />)
    frames.flush()
  })

  // 4. More than 2s passes (scrollingUntil expires) and composer shrinks pane (attachment staged / message queued).
  now += 3_000
  ctrl.layout.clientHeight = 618
  await act(async () => {
    root.render(<Harness revision="r3" turnId="turn-1" live={true} onlyTurn={true} showPrompt={true} ctrl={ctrl} />)
    frames.flush()
  })

  const reserve = ctrl.pane!.querySelector<HTMLElement>(".ap-reserve")
  const prompt = ctrl.pane!.querySelector<HTMLElement>("[data-turn-prompt]")
  assert.equal(reserve?.style.height ?? "", "", "first turn already near top must not reserve artificial spacer height")
  assert.equal(ctrl.scrollTop, 0, "pane must stay at top instead of scrolling first message under header")
  assert.ok(prompt!.getBoundingClientRect().top >= ctrl.pane!.getBoundingClientRect().top, "first message top must remain below pane top")
})

test("Row 1647: first turn does not cache stays=false when pane has zero height on initial send", async t => {
  const frames = installFrameStub(t)
  const realNow = Date.now
  let now = 2_000_000
  Date.now = () => now
  t.after(() => { Date.now = realNow })

  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })

  const ctrl = createPaneController({
    paneTop: 112,
    clientWidth: 0,
    clientHeight: 0,
    paddingTop: 4,
    paddingBottom: 12,
    turnOffsetTop: 46,
    turnHeight: 292,
  })

  await act(async () => {
    root.render(<Harness revision="r0" turnId={undefined} live={false} onlyTurn={false} showPrompt={false} ctrl={ctrl} />)
    frames.flush()
  })

  // Send while pane still has 0x0 box.
  await act(async () => {
    root.render(<Harness revision="r1" turnId="turn-1" live={true} onlyTurn={true} showPrompt={true} ctrl={ctrl} />)
    frames.flush()
  })

  // Layout arrives (long 12-line first message that fits in 657px pane).
  ctrl.layout.clientWidth = 1000
  ctrl.layout.clientHeight = 657
  now += 3_000
  await act(async () => {
    root.render(<Harness revision="r2" turnId="turn-1" live={true} onlyTurn={true} showPrompt={true} ctrl={ctrl} />)
    frames.flush()
  })

  const reserve = ctrl.pane!.querySelector<HTMLElement>(".ap-reserve")
  assert.equal(reserve?.style.height ?? "", "", "zero-box send must not lock stays=false once laid out")
  assert.equal(ctrl.scrollTop, 0, "long first message fitting in pane must stay at scrollTop 0")
})

test("Row 1647: reserved spacer never lets stale wasAtEnd resume tail-following and clip prompt top", async t => {
  const frames = installFrameStub(t)
  const realNow = Date.now
  let now = 3_000_000
  Date.now = () => now
  t.after(() => { Date.now = realNow })

  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })

  // Tall leading notices push turn below clientHeight / 3 so .ap-reserve is legitimately used.
  const ctrl = createPaneController({
    paneTop: 112,
    clientWidth: 1000,
    clientHeight: 657,
    paddingTop: 4,
    paddingBottom: 12,
    turnOffsetTop: 320,
    turnHeight: 120,
  })

  await act(async () => {
    root.render(<Harness revision="r0" turnId={undefined} live={false} onlyTurn={false} showPrompt={false} ctrl={ctrl} />)
    frames.flush()
  })

  await act(async () => {
    root.render(<Harness revision="r1" turnId="turn-1" live={true} onlyTurn={true} showPrompt={true} ctrl={ctrl} />)
    frames.flush()
  })

  now += 3_000
  ctrl.layout.clientHeight = 618
  await act(async () => {
    root.render(<Harness revision="r2" turnId="turn-1" live={true} onlyTurn={true} showPrompt={true} ctrl={ctrl} />)
    frames.flush()
  })

  const prompt = ctrl.pane!.querySelector<HTMLElement>("[data-turn-prompt]")
  assert.ok(
    prompt!.getBoundingClientRect().top >= ctrl.pane!.getBoundingClientRect().top,
    `prompt top (${prompt!.getBoundingClientRect().top}) must not clip above pane top (${ctrl.pane!.getBoundingClientRect().top}) while .ap-reserve is active`,
  )
})

test("Row 1647: compact phone pane keeps first message unclipped under Start of conversation", async t => {
  const frames = installFrameStub(t)
  const realNow = Date.now
  let now = 4_000_000
  Date.now = () => now
  t.after(() => { Date.now = realNow })

  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })

  // Compact phone height with keyboard open: clientHeight 171px, Start of conversation pushes turn to 60px (> 171/3 = 57px).
  const ctrl = createPaneController({
    paneTop: 92,
    clientWidth: 374,
    clientHeight: 171,
    paddingTop: 4,
    paddingBottom: 12,
    turnOffsetTop: 60,
    turnHeight: 96,
  })

  await act(async () => {
    root.render(<Harness revision="r0" turnId={undefined} live={false} onlyTurn={false} showPrompt={false} ctrl={ctrl} />)
    frames.flush()
  })

  await act(async () => {
    root.render(<Harness revision="r1" turnId="turn-1" live={true} onlyTurn={true} showPrompt={true} ctrl={ctrl} />)
    frames.flush()
  })

  now += 3_000
  await act(async () => {
    root.render(<Harness revision="r2" turnId="turn-1" live={true} onlyTurn={true} showPrompt={true} ctrl={ctrl} />)
    frames.flush()
  })

  const prompt = ctrl.pane!.querySelector<HTMLElement>("[data-turn-prompt]")
  assert.equal(ctrl.scrollTop, 0, "compact phone first turn must stay at scrollTop 0")
  assert.ok(prompt!.getBoundingClientRect().top >= ctrl.pane!.getBoundingClientRect().top, "phone first prompt must stay unclipped")
})

test("Row 1647: a running turn that already fills the pane opens at its end while its prompt is not drawn yet", async t => {
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  // Hooks run in this order: the page is taken down while the frame stub is still there.
  t.after(async () => { await act(async () => root.unmount()); container.remove() })
  const frames = installFrameStub(t)

  const ctrl = createPaneController({ paneTop: 112, clientWidth: 1000, clientHeight: 657, paddingTop: 4, paddingBottom: 12, turnOffsetTop: 46, turnHeight: 2400 })
  const atEnd = () => ctrl.pane!.scrollHeight - ctrl.pane!.clientHeight

  // A reloaded page mounts the pane before the transcript is read, then draws the newest parts of the turn without its prompt.
  await act(async () => {
    root.render(<Harness revision="r0" turnId={undefined} live={false} onlyTurn={false} showPrompt={false} ctrl={ctrl} />)
    frames.flush()
  })
  await act(async () => {
    root.render(<Harness revision="r1" turnId="turn-1" live={true} onlyTurn={true} showPrompt={false} ctrl={ctrl} />)
    frames.flush()
  })
  assert.equal(ctrl.scrollTop, atEnd(), "the first drawn parts must show the end of the reply")

  // The rest of the turn and its prompt arrive above.
  ctrl.layout.turnHeight = 3000
  await act(async () => {
    root.render(<Harness revision="r2" turnId="turn-1" live={true} onlyTurn={true} showPrompt={true} ctrl={ctrl} />)
    frames.flush()
  })
  assert.equal(ctrl.scrollTop, atEnd(), "the pane must stay at the end when the prompt is drawn")
})

test("Row 2476: usePaneScroll binary-searches turns in remember(), coalesces touchmove/scroll bursts, and flushes trailing state", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { configurable: true, get: () => false })
  t.after(() => {
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
  })
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })
  const frames = installFrameStub(t)

  const TURN_COUNT = 40
  const TURN_HEIGHT = 250
  const VIEW_HEIGHT = 600
  let scrollTop = TURN_COUNT * TURN_HEIGHT - VIEW_HEIGHT
  let turnRectReads = 0
  let paneCompleteEvents = 0
  let paneEl: HTMLDivElement | null = null
  let latestAway = false
  let latestAwayStart = false

  function MultiTurnHarness({ revision }: { readonly revision: string }) {
    const area = useRef<HTMLDivElement | null>(null)
    const follow = usePaneScroll(area, revision, `t-${TURN_COUNT - 1}`, false, revision, false)
    latestAway = follow.away
    latestAwayStart = follow.awayStart
    return (
      <div
        ref={node => {
          area.current = node
          if (node && node !== paneEl) {
            paneEl = node
            Object.defineProperty(node, "clientWidth", { configurable: true, get: () => 390 })
            Object.defineProperty(node, "clientHeight", { configurable: true, get: () => VIEW_HEIGHT })
            Object.defineProperty(node, "scrollHeight", { configurable: true, get: () => TURN_COUNT * TURN_HEIGHT })
            Object.defineProperty(node, "scrollTop", {
              configurable: true,
              get: () => scrollTop,
              set: (v: number) => { scrollTop = Math.max(0, Math.min(TURN_COUNT * TURN_HEIGHT - VIEW_HEIGHT, Number(v) || 0)) },
            })
            node.getBoundingClientRect = () => box(0, 390, VIEW_HEIGHT)
            node.addEventListener("pane-complete", () => { paneCompleteEvents += 1 })
          }
        }}
        className="agent-terminal ap"
        {...follow.events}
      >
        {Array.from({ length: TURN_COUNT }, (_, idx) => (
          <article
            key={idx}
            className="ap-turn"
            data-turn-id={`t-${idx}`}
            ref={el => {
              if (!el) return
              el.getBoundingClientRect = () => {
                turnRectReads += 1
                return box(idx * TURN_HEIGHT - scrollTop, 390, TURN_HEIGHT)
              }
            }}
          >
            <div
              className="pane-transcript-prompt"
              data-turn-prompt=""
              ref={el => {
                if (!el) return
                el.getBoundingClientRect = () => box(idx * TURN_HEIGHT + 10 - scrollTop, 390, 40)
              }}
            >
              Prompt {idx}
            </div>
          </article>
        ))}
      </div>
    )
  }

  await act(async () => {
    root.render(<MultiTurnHarness revision="r40" />)
    frames.flush()
  })
  const pane = container.querySelector<HTMLDivElement>(".agent-terminal")!
  assert.ok(pane)

  // Rapid burst of 15 touchmove + scroll events scrolling up near turn 35:
  // must binary-search turns (O(log N) rect reads, not 15 * 40 = 600), and coalesce pane-complete dispatches.
  const ViewEvent = pane.ownerDocument.defaultView!.Event
  turnRectReads = 0
  paneCompleteEvents = 0
  await act(async () => {
    for (let i = 1; i <= 15; i++) {
      scrollTop = TURN_COUNT * TURN_HEIGHT - VIEW_HEIGHT - i * 40
      pane.dispatchEvent(new ViewEvent("touchmove", { bubbles: true }))
      pane.dispatchEvent(new ViewEvent("scroll"))
    }
  })
  assert.equal(paneCompleteEvents, 1, "rapid touchmove burst dispatches pane-complete once, not per pixel")
  assert.ok(turnRectReads > 0 && turnRectReads < TURN_COUNT, `binary search + coalescing should read fewer than one full linear scan (${TURN_COUNT}) across 15 scroll events, got ${turnRectReads}`)
  assert.equal(latestAway, true, "leaving the end marks pane away immediately")
  assert.equal(latestAwayStart, true, "first prompt above viewport marks awayStart")

  // Trailing timer flushes awayStart=false even if scrollend never fires after scrolling near top.
  await act(async () => {
    scrollTop = 5
    pane.dispatchEvent(new ViewEvent("scroll"))
  })
  await act(async () => {
    await new Promise(resolve => setTimeout(resolve, 110))
  })
  assert.equal(latestAwayStart, false, "trailing flush updates awayStart once first prompt is visible")
})

test("Row 2476: resize() during rapid scroll burst never snaps scrollTop back, scrollTop=0 refreshes anchor for pageOlder, and DOM turn insertion invalidates firstPrompt cache", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { configurable: true, get: () => false })
  t.after(() => {
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
  })
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })
  const frames = installFrameStub(t)

  const TURN_COUNT = 20
  const TURN_HEIGHT = 250
  const VIEW_HEIGHT = 600
  let extraAboveHeight = 0
  let extraBelowHeight = 0
  let scrollTop = TURN_COUNT * TURN_HEIGHT - VIEW_HEIGHT
  let paneEl: HTMLDivElement | null = null
  let latestAwayStart = false

  function StreamScrollHarness({ outputRev }: { readonly outputRev: string }) {
    const area = useRef<HTMLDivElement | null>(null)
    const follow = usePaneScroll(area, "r20", `t-${TURN_COUNT - 1}`, true, outputRev, false)
    latestAwayStart = follow.awayStart
    return (
      <div
        ref={node => {
          area.current = node
          if (node && node !== paneEl) {
            paneEl = node
            Object.defineProperty(node, "clientWidth", { configurable: true, get: () => 390 })
            Object.defineProperty(node, "clientHeight", { configurable: true, get: () => VIEW_HEIGHT })
            Object.defineProperty(node, "scrollHeight", {
              configurable: true,
              get: () => extraAboveHeight + TURN_COUNT * TURN_HEIGHT + extraBelowHeight,
            })
            Object.defineProperty(node, "scrollTop", {
              configurable: true,
              get: () => scrollTop,
              set: (v: number) => {
                const max = Math.max(0, extraAboveHeight + TURN_COUNT * TURN_HEIGHT + extraBelowHeight - VIEW_HEIGHT)
                scrollTop = Math.max(0, Math.min(max, Number(v) || 0))
              },
            })
            node.getBoundingClientRect = () => box(0, 390, VIEW_HEIGHT)
          }
        }}
        className="agent-terminal ap"
        {...follow.events}
      >
        {Array.from({ length: TURN_COUNT }, (_, idx) => (
          <article
            key={idx}
            className="ap-turn"
            data-turn-id={`t-${idx}`}
            ref={el => {
              if (!el) return
              el.getBoundingClientRect = () => box(extraAboveHeight + idx * TURN_HEIGHT - scrollTop, 390, TURN_HEIGHT)
            }}
          >
            <div
              className="pane-transcript-prompt"
              data-turn-prompt=""
              ref={el => {
                if (!el) return
                el.getBoundingClientRect = () => box(extraAboveHeight + idx * TURN_HEIGHT + 10 - scrollTop, 390, 40)
              }}
            >
              Prompt {idx}
            </div>
          </article>
        ))}
      </div>
    )
  }

  await act(async () => {
    root.render(<StreamScrollHarness outputRev="o0" />)
    frames.flush()
  })
  const pane = container.querySelector<HTMLDivElement>(".agent-terminal")!
  const ViewEvent = pane.ownerDocument.defaultView!.Event
  const ViewWheelEvent = pane.ownerDocument.defaultView!.WheelEvent

  // 1. User wheels up (person(true) records pre-scroll anchor), browser applies scroll delta within 1 ms,
  //    then streaming output grows below the viewport and triggers resize() inside the 80 ms window.
  //    scrollTop must stay at the user's scrolled position and NEVER snap back.
  await act(async () => {
    pane.dispatchEvent(new ViewWheelEvent("wheel", { bubbles: true, deltaY: -80 }))
    scrollTop -= 80
    pane.dispatchEvent(new ViewEvent("scroll"))
    extraBelowHeight += 60
    root.render(<StreamScrollHarness outputRev="o1" />)
    frames.flush()
  })
  const expectedAfterWheel = TURN_COUNT * TURN_HEIGHT - VIEW_HEIGHT - 80
  assert.equal(scrollTop, expectedAfterWheel, "streaming resize() within 80 ms of wheel scroll must not rubber-band scrollTop")

  assert.equal(pane.style.overflowAnchor, "", "inline turns keep native scroll anchoring")

  // Multiple rapid touchmove + scroll steps interleaved with streaming resize() every step.
  await act(async () => {
    for (let step = 1; step <= 4; step++) {
      pane.dispatchEvent(new ViewEvent("touchmove", { bubbles: true }))
      scrollTop -= 30
      pane.dispatchEvent(new ViewEvent("scroll"))
      extraBelowHeight += 25
      root.render(<StreamScrollHarness outputRev={`o${step + 1}`} />)
      frames.flush()
    }
  })
  assert.equal(scrollTop, expectedAfterWheel - 120, "rapid scroll steps during live streaming must not snap back")

  // 2. Scroll to scrollTop = 0 within 80 ms (no scrollend), then pageOlder prepends 500 px above:
  //    boundary scroll must have refreshed anchor so resize() shifts scrollTop down by +500 px.
  await act(async () => {
    scrollTop = 0
    pane.dispatchEvent(new ViewEvent("scroll"))
    extraAboveHeight += 500
    root.render(<StreamScrollHarness outputRev="o-older" />)
    frames.flush()
  })
  assert.equal(scrollTop, 500, "boundary scroll to scrollTop=0 must refresh anchor so prepended turns compensate drift")

  // 3. DOM turn insertion before turn 0 without changing revision invalidates firstPromptRef cache.
  await act(async () => {
    scrollTop = 480
    pane.dispatchEvent(new ViewEvent("scroll"))
    await new Promise(resolve => setTimeout(resolve, 95))
  })
  assert.equal(latestAwayStart, false, "before prepending, turn 0 sits inside viewport at scrollTop=480 with 500px above")
  await act(async () => {
    const prepended = pane.ownerDocument.createElement("article")
    prepended.className = "ap-turn"
    prepended.dataset.turnId = "t-prepended"
    prepended.getBoundingClientRect = () => box(-300, 390, 250)
    const prompt = pane.ownerDocument.createElement("div")
    prompt.setAttribute("data-turn-prompt", "")
    prompt.getBoundingClientRect = () => box(-290, 390, 40)
    prepended.append(prompt)
    pane.prepend(prepended)
    await Promise.resolve()
    scrollTop = 470
    pane.dispatchEvent(new ViewEvent("scroll"))
    await new Promise(resolve => setTimeout(resolve, 95))
  })
  assert.equal(latestAwayStart, true, "DOM turn prepend must invalidate firstPromptRef so awayStart reflects the new first prompt")
})

test("row 2815: the rest of an answer drawn below the reader leaves the page where it is, drawn above them it keeps their line", async t => {
  const prevHidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { configurable: true, get: () => false })
  t.after(() => {
    if (prevHidden) Object.defineProperty(document, "hidden", prevHidden)
    else delete (document as { hidden?: boolean }).hidden
  })
  const VIEW = 600, CODE = 3000, REST = 20_000
  // The answer's beginning is one code block taller than the pane; its rest is still to come at the mark, and the next prompt follows.
  for (const { name, at, moves, delta = 0, touch = false, above = 0 } of [
    { name: "inside a tall code block", at: 1500, moves: 0 },
    { name: "markdown replaced as an earlier turn grows", at: 1500, moves: 75, above: 75 },
    { name: "at the end of the block, with the mark and the next prompt in view", at: CODE - 200, moves: 0 },
    { name: "below the mark", at: CODE + 60, moves: REST },
    { name: "slow wheel while expanding", at: CODE + 60, moves: REST, delta: -4 },
    { name: "fast wheel while expanding", at: CODE + 500, moves: REST, delta: -440 },
    { name: "finger while expanding", at: CODE + 60, moves: REST, delta: -35, touch: true },
  ]) await t.test(name, async t => {
    const container = document.createElement("div")
    document.body.append(container)
    const root = createRoot(container)
    t.after(async () => { await act(async () => root.unmount()); container.remove() })
    const frames = installFrameStub(t)
    let scrollTop = at, rest = 0, shift = 0
    const place = (top: () => number, height: () => number) => (el: HTMLElement | null) => { if (el) el.getBoundingClientRect = () => box(top() + shift - scrollTop, 390, height()) }
    function Harness({ whole }: { readonly whole: boolean }) {
      const area = useRef<HTMLDivElement | null>(null)
      const follow = usePaneScroll(area, whole ? `whole-${rest}` : "cut", "t-1", false)
      return <div className="agent-terminal ap" data-pane-anchor {...follow.events} ref={node => {
        area.current = node
        if (!node) return
        Object.defineProperty(node, "clientWidth", { configurable: true, get: () => 390 })
        Object.defineProperty(node, "clientHeight", { configurable: true, get: () => VIEW })
        Object.defineProperty(node, "scrollHeight", { configurable: true, get: () => CODE + 20 + rest + 5000 })
        Object.defineProperty(node, "scrollTop", { configurable: true, get: () => scrollTop, set: (value: number) => { scrollTop = value } })
        node.getBoundingClientRect = () => box(0, 390, VIEW)
      }}>
        <article className="ap-turn" ref={place(() => 0, () => CODE + 20 + rest)}>
          <div data-entry-key="answer" ref={place(() => 0, () => CODE + rest)}><div className="ap-md">
            <pre key={whole ? "full" : "preview"} ref={place(() => 0, () => CODE)}>code</pre>
            {whole ? <p ref={place(() => CODE, () => REST)}>rest</p> : null}
          </div></div>
          {whole ? null : <span data-answer-rest ref={place(() => CODE, () => 20)}>Loading</span>}
        </article>
        <article className="ap-turn" ref={place(() => CODE + 20 + rest, () => 5000)}>
          <div data-turn-prompt="" ref={place(() => CODE + (delta === -440 ? 550 : 100) + rest, () => 40)}>Next prompt</div>
        </article>
      </div>
    }
    await act(async () => { root.render(<Harness whole={false} />); frames.flush() })
    scrollTop = at
    const pane = container.querySelector<HTMLDivElement>(".agent-terminal")!
    const View = pane.ownerDocument.defaultView!
    await act(async () => { pane.dispatchEvent(new View.WheelEvent("wheel", { bubbles: true, deltaY: -1 })) })
    assert.equal(scrollTop, at)
    if (delta) {
      await act(async () => {
        pane.dispatchEvent(touch ? new View.Event("touchmove") : new View.WheelEvent("wheel", { bubbles: true, deltaY: delta }))
      })
      // The compositor has applied the gesture before its scroll event reaches the pane.
      scrollTop += delta
    }
    rest = REST
    shift = above
    await act(async () => { root.render(<Harness whole />); frames.flush() })
    assert.equal(scrollTop - (at + moves + delta), 0, "loading must not undo the gesture")
    if (moves === REST) {
      // A prepended turn above the reader gets its actual height after the first scroll adjustment.
      // Chrome delivers the adjustment's scroll events before ResizeObserver sees this second layout.
      rest += 6000
      await act(async () => {
        pane.dispatchEvent(new View.Event("scroll"))
        pane.dispatchEvent(new View.Event("scrollend"))
        root.render(<Harness whole />)
        frames.flush()
      })
      assert.equal(scrollTop, at + moves + delta + 6000, "the second layout must keep the original prompt in place")
    }
  })
})

test("row 2815: prepending stored answers keeps the prompt in place before the next resize notification", async t => {
  const view = document.defaultView!
  const original = Object.getOwnPropertyDescriptor(view, "ResizeObserver")
  const hidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { configurable: true, value: false })
  let notify = () => {}
  class Observer {
    constructor(callback: () => void) { notify = callback }
    observe() {}
    unobserve() {}
    disconnect() {}
  }
  Object.defineProperty(view, "ResizeObserver", { configurable: true, value: Observer })
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => {
    await act(async () => root.unmount())
    container.remove()
    if (original) Object.defineProperty(view, "ResizeObserver", original)
    else Reflect.deleteProperty(view, "ResizeObserver")
    if (hidden) Object.defineProperty(document, "hidden", hidden)
    else Reflect.deleteProperty(document, "hidden")
  })
  let scrollTop = 0, height = 638
  function History({ older }: { older: boolean }) {
    const area = useRef<HTMLDivElement | null>(null)
    // Paging history leaves the latest output revision unchanged.
    const follow = usePaneScroll(area, "same", "current", false)
    const top = () => (older ? height : 0) - scrollTop
    return <div data-pane-anchor {...follow.events} ref={node => {
      area.current = node
      if (!node) return
      Object.defineProperties(node, {
        scrollTop: { configurable: true, get: () => scrollTop, set: (y: number) => { scrollTop = y } },
        scrollHeight: { configurable: true, get: () => 4000 + (older ? height : 0) },
        clientHeight: { configurable: true, value: 600 },
      })
      node.getBoundingClientRect = () => box(0, 390, 600)
    }}>
      {older && <article className="ap-turn" ref={el => { if (el) el.getBoundingClientRect = () => box(-scrollTop, 390, height) }}>Earlier</article>}
      <article className="ap-turn" ref={el => { if (el) el.getBoundingClientRect = () => box(top(), 390, 4000) }}>
        <div data-turn-prompt="" ref={el => { if (el) el.getBoundingClientRect = () => box(top() + 4, 390, 48) }}>Keep reading</div>
      </article>
    </div>
  }
  await act(async () => root.render(<History older={false} />))
  await act(async () => { notify() })
  const pane = container.firstElementChild!
  const prompt = pane.querySelector("[data-turn-prompt]")!
  await act(async () => {
    pane.dispatchEvent(new view.WheelEvent("wheel", { bubbles: true, deltaY: -5000 }))
    scrollTop = 0
    pane.dispatchEvent(new view.Event("scroll"))
  })
  assert.equal(prompt.getBoundingClientRect().top, 4)
  await act(async () => root.render(<History older />))
  assert.equal(prompt.getBoundingClientRect().top, 4)
  await act(async () => {
    height += 1200
    pane.querySelector(".ap-turn")!.textContent = "The rest of the older answer"
  })
  assert.equal(prompt.getBoundingClientRect().top, 4)
  height += 400
  await act(async () => { notify() })
  assert.equal(prompt.getBoundingClientRect().top, 4)
})

test("reading upward asks for history before the first scroll or previous prompt reaches the edge", async t => {
  const view = document.defaultView!
  const hidden = Object.getOwnPropertyDescriptor(document, "hidden")
  Object.defineProperty(document, "hidden", { configurable: true, value: false })
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => {
    await act(async () => root.unmount())
    container.remove()
    if (hidden) Object.defineProperty(document, "hidden", hidden)
    else Reflect.deleteProperty(document, "hidden")
  })
  installFrameStub(t)
  let requests = 0
  function History() {
    const area = useRef<HTMLDivElement | null>(null)
    const follow = usePaneScroll(area, "same", "last", false, "same", false, () => { requests++ })
    return <><div {...follow.events} ref={area} /><button onClick={follow.previousPrompt}>Previous prompt</button></>
  }
  await act(async () => root.render(<History />))
  const pane = container.firstElementChild as HTMLElement
  let behavior: ScrollBehavior | undefined
  Object.defineProperties(pane, { scrollHeight: { value: 5000 }, clientHeight: { value: 600 }, scrollTo: { value: (options: ScrollToOptions) => { behavior = options.behavior } } })
  pane.scrollTop = 3200
  const wheel = (deltaY: number) => pane.dispatchEvent(new view.WheelEvent("wheel", { bubbles: true, deltaY }))
  await act(async () => { wheel(120) })
  assert.equal(requests, 0)
  await act(async () => { wheel(-120) })
  assert.equal(requests, 1, "wheel before the browser scrolls")
  await act(async () => container.querySelector("button")!.click())
  assert.equal(requests, 2, "previous prompt")
  assert.equal(behavior, "instant", "the next press starts at the previous destination")
  await act(async () => { pane.dispatchEvent(new view.KeyboardEvent("keydown", { bubbles: true, key: "PageUp" })) })
  assert.equal(requests, 3, "PageUp")
})
