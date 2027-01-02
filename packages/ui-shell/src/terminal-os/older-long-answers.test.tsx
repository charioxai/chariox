// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2815: every line of an answer is a row of the page, and each step of reading back costs time for all rows drawn so far.
// An older answer longer than its outline row is therefore read and drawn whole only once the reader comes near its rest.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { FakeKernel, id, mount } from "./shell-test-support.js"
import { watchOutput } from "./output-visibility.js"
import { completePane } from "./use-pane-scroll.js"

const INLINE = 16 * 1024
const LONG = 64 * 1024
const text = (start: string, end: string) => start.padEnd(LONG - end.length, " word") + end
const answer = (turn: number) => text(`Answer ${turn} begins`, `Answer ${turn} ends`)
const blobOf = (sequence: number) => `history:${sequence}:${sequence}`

/** A row longer than the outline's inline limit, as the kernel sends it: its beginning, and the blob that holds all of it. */
const longRow = (sequence: number, kind: string, whole: string) => ({
  row: { entry_index: sequence, fragment_start: 0, fragment_end: INLINE, total_chars: whole.length, entry: { kind, agent_id: "agent-1", merge_key: `m${sequence}`, text: whole.slice(0, INLINE) } },
  blob: { blob_id: blobOf(sequence), kind, title: "", summary: "", sequence_start: sequence, sequence_end: sequence, entry_count: 1, total_chars: whole.length, timestamp_ms: sequence },
  content: { blob_id: blobOf(sequence), entries: [{ entry_index: sequence, fragment_start: 0, fragment_end: whole.length, total_chars: whole.length, entry: { kind, agent_id: "agent-1", merge_key: `m${sequence}`, text: whole } }] },
})

/** Five settled turns with long answers; the page brought the whole text of the fourth along, as the kernel's 1 MB of prefetched text does. */
async function openConversation(t: TestContext, longPromptOf?: number, missing: ReadonlySet<string> = new Set(), pass = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms)), waitForOlder?: Promise<void>, inline = false, count = 5, scope: "all" | "initial" = "all") {
  const contents = new Map<string, unknown>()
  const turns = Array.from({ length: count }, (_, index) => {
    const turn = index + 1
    const reply = longRow(turn * 10 + 1, "provider_output", answer(turn))
    const prompt = longRow(turn * 10, "user_prompt", text(`Prompt ${turn} begins`, `Prompt ${turn} ends`))
    contents.set(reply.blob.blob_id, reply.content)
    contents.set(prompt.blob.blob_id, prompt.content)
    const long = turn === longPromptOf
    return {
      turn_id: `turn-${turn}`, prompt_id: `turn-${turn}`, started_at_ms: turn * 10, completed_at_ms: turn * 10 + 1, lifecycle: "completed",
      user_prompt: long ? prompt.row : { entry_index: turn * 10, entry: { kind: "user_prompt", agent_id: "agent-1", text: `Question ${turn}` } },
      entries: inline ? [{ entry_index: turn * 10 + 1, entry: { kind: "provider_output", agent_id: "agent-1", text: "word ".repeat(1020) + `Answer ${turn} ends` } }] : [reply.row], blobs: inline ? [] : long ? [prompt.blob, reply.blob] : [reply.blob],
    }
  })
  let history = { SessionHistoryOutline: { agents: [{ agent_id: "agent-1", turns, next_cursor: undefined, prefetched_blobs: inline ? [] : [contents.get(blobOf(41))] }] } }
  const asked: string[] = []
  const page = await mount(t, {
    localKernelId: id("k1"),
    beforeStart: ({ kernel }: { readonly kernel: FakeKernel }) => {
      const send = kernel.send.bind(kernel)
      kernel.send = async <R,>(request: Parameters<typeof send>[0]): Promise<R> => {
        if ("GetSessionHistoryOutline" in request) return history as R
        if ("GetSessionHistoryBlobContent" in request) {
          const { blob_id } = request.GetSessionHistoryBlobContent as { blob_id: string }
          asked.push(blob_id)
          if (blob_id !== blobOf(51)) await waitForOlder
          if (missing.has(blob_id)) throw new Error("This output is no longer stored.")
          return { SessionHistoryBlobContent: contents.get(blob_id) } as R
        }
        if ("GetSessionHistoryBlobContents" in request) {
          const { blob_ids } = request.GetSessionHistoryBlobContents as { blob_ids: string[] }
          asked.push(...blob_ids)
          if (blob_ids.some(id => id !== blobOf(51))) await waitForOlder
          return { SessionHistoryBlobContents: { blobs: blob_ids.map(blob => contents.get(blob)) } } as R
        }
        const reply = await send<Record<string, unknown>>(request)
        const view = (reply as { SessionViewAttached?: Record<string, unknown> }).SessionViewAttached
        return (view ? { SessionViewAttached: { ...view, history } } : reply) as R
      }
    },
  })
  // What the reader comes near is said by the test: jsdom has no layout.
  const watched = new Set<{ readonly observer: object; readonly target: Element; readonly tell: (near: boolean) => void }>()
  Object.assign(page.doc.defaultView!, { IntersectionObserver: class {
    readonly mine = new Set<{ readonly observer: object; readonly target: Element; readonly tell: (near: boolean) => void }>()
    constructor(readonly callback: (entries: { isIntersecting: boolean; intersectionRatio: number; target: Element }[]) => void, readonly options: IntersectionObserverInit) {}
    observe(target: Element) {
      const watch = { observer: this, target, tell: (near: boolean) => this.callback([{ isIntersecting: near, intersectionRatio: near ? 1 : 0, target }]) }
      this.mine.add(watch); watched.add(watch)
    }
    unobserve(target: Element) { for (const watch of this.mine) if (watch.target === target) { this.mine.delete(watch); watched.delete(watch) } }
    disconnect() { for (const watch of this.mine) watched.delete(watch); this.mine.clear() }
  } })
  const settle = () => act(() => pass(60))
  await act(async () => { page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await page.openRoom()
  const turn = (number: number) => page.doc.querySelector<HTMLElement>(`[data-room-pane='agent-1'] [data-turn-id='turn-${number}']`)
  for (let i = 0; i < 50 && !turn(count)?.textContent?.includes(`Answer ${count} ends`); i += 1) await settle()
  // The reader's first gesture has the turns above drawn, too; a pane that opens begins with the newest.
  await act(async () => { completePane(page.doc.querySelector("[data-room-pane='agent-1'] .agent-terminal"), true, scope) })
  await settle()
  const said = (number: number) => turn(number)?.textContent ?? ""
  // The text of a loaded answer remains selectable even when its formatted rendering is released.
  const whole = () => [1, 2, 3, 4, 5].filter(number => !turn(number)?.querySelector("[data-answer-text]") && said(number).includes(`Answer ${number} ends`))
  const come = (number: number) => { for (const watch of [...watched]) if (turn(number)?.contains(watch.target)) watch.tell(true) }
  const near = async (number: number) => {
    await act(async () => { come(number) })
    await settle()
  }
  const press = async (key: string, metaKey = false) => {
    const pane = page.doc.querySelector("[data-room-pane='agent-1'] .agent-terminal")!
    await act(async () => { pane.dispatchEvent(new (page.doc.defaultView as unknown as { KeyboardEvent: typeof KeyboardEvent }).KeyboardEvent("keydown", { key, ctrlKey: !metaKey, metaKey, bubbles: true, cancelable: true })) })
    await settle()
  }
  const leave = async (number: number) => {
    await act(async () => { for (const watch of [...watched]) if (turn(number)?.contains(watch.target)) watch.tell(false) })
    await settle()
  }
  const watchers = () => new Set([...watched].filter(watch => watch.target.matches("[data-answer-rest], .ap-turn")).map(watch => watch.observer))
  const pane = page.doc.querySelector<HTMLElement>("[data-room-pane='agent-1'] .agent-terminal")!
  const storeLatest = async () => {
    const reply = longRow(51, "provider_output", answer(5))
    const updated = turns.map(turn => turn.turn_id === "turn-5" ? { ...turn, entries: [reply.row], blobs: [reply.blob] } : turn)
    history = { SessionHistoryOutline: { agents: [{ agent_id: "agent-1", turns: updated, next_cursor: undefined, prefetched_blobs: [reply.content] }] } }
    await act(async () => { page.kernel.setStatus({ state: "reconnecting", reason: "connection lost" }) })
    await act(async () => { page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await settle()
  }
  return { page, pane, asked, come, near, press, said, whole, leave, watchers, watched, settle, turn, storeLatest }
}

test("row 2815: an older long answer is neither read nor drawn whole before the reader comes near its rest", async t => {
  const view = await openConversation(t)
  for (const turn of [1, 2, 3, 4, 5]) assert.ok(view.said(turn).includes(`Answer ${turn} begins`), `turn ${turn} shows the beginning of its answer`)
  assert.deepEqual(view.whole(), [5], "only the latest answer is drawn whole, also when the page brought an older one along")
  assert.deepEqual(view.asked.filter(blob => blob !== blobOf(51)), [], "no older answer is asked for")
  assert.match(view.said(1), /Loading the rest of this answer/, "a cut answer says that it is cut")

  await view.near(2)
  assert.deepEqual(view.whole(), [2, 5], "the answer the reader comes near is drawn whole")
  assert.deepEqual(view.asked.filter(blob => blob !== blobOf(51)), [blobOf(21)], "and only that one is read, once")
  assert.doesNotMatch(view.said(2), /Loading the rest of this answer/)

  await view.near(4)
  assert.deepEqual(view.whole(), [2, 4, 5], "text that is already here is drawn when the reader comes near; an answer drawn whole stays whole")
  assert.ok(!view.asked.includes(blobOf(41)), "and is not read again")
})

test("row 2815: find searches every loaded answer to its end, and select all has them whole", async t => {
  for (const key of ["f", "a"]) await t.test(`Ctrl+${key}`, async t => {
    const view = await openConversation(t)
    assert.deepEqual(view.whole(), [5])
    await view.press(key)
    assert.deepEqual(view.whole(), [1, 2, 3, 4, 5])
  })
})

test("row 2815: the rest of an older long prompt is still read at once", async t => {
  const view = await openConversation(t, 2)
  assert.ok(view.asked.includes(blobOf(20)), "editing a prompt or taking it back needs all of it")
  assert.ok(view.said(2).includes("Prompt 2 begins"))
  assert.deepEqual(view.whole(), [5])
})

test("row 2815: the rest of an answer that is gone is asked for a few times, then the page says so and offers another try", async t => {
  const missing = new Set([blobOf(21)])
  // Every timer of the page is the test's from the start: one set before and cleared after a change of clocks would run on.
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const pass = async (ms: number) => { t.mock.timers.tick(ms); for (let i = 0; i < 20; i += 1) await new Promise(resolve => setImmediate(resolve)) }
  try {
    const view = await openConversation(t, undefined, missing, pass)
    const settle = () => act(() => pass(0))
    const wait = async (times: number) => { for (let i = 0; i < times; i += 1) await act(() => pass(5000)) }
    const asks = () => view.asked.filter(blob => blob === blobOf(21)).length
    const button = () => view.page.doc.querySelector<HTMLButtonElement>("[data-turn-id='turn-2'] [data-action='load-message-rest']")
    await act(async () => { view.come(2) })
    await settle()
    assert.equal(asks(), 1)
    assert.match(view.said(2), /Loading the rest of this answer/, "the words stay while the rest is still being read")
    assert.equal(button(), null)

    // Nobody can answer while the connection is away, so that time does not count.
    await act(async () => { view.page.kernel.setStatus({ state: "reconnecting", reason: "connection lost" }) })
    await settle()
    const before = asks()
    await wait(10)
    assert.equal(asks(), before)
    assert.match(view.said(2), /Loading the rest of this answer/)
    await act(async () => { view.page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await settle()

    await wait(20)
    const last = asks()
    assert.ok(last >= 3 && last <= 6, `a few asks, not ${last}`)
    assert.match(view.said(2), /The rest of this answer could not be loaded/)
    assert.doesNotMatch(view.said(2), /Loading the rest/)
    assert.ok(view.said(2).includes("Answer 2 begins"), "the beginning stays")
    await wait(20)
    assert.equal(asks(), last, "nothing is asked for without end")

    missing.clear()
    await act(async () => { button()!.click() })
    await settle()
    assert.equal(asks(), last + 1)
    assert.ok(view.said(2).includes("Answer 2 ends"))
    assert.equal(button(), null)
    assert.doesNotMatch(view.said(2), /the rest of this answer/i)
  } finally { t.mock.timers.reset() }
})

test("row 2815: one pane shares the watcher for all cut answers", async t => {
  const view = await openConversation(t)
  assert.equal(view.watchers().size, 1)
})

test("a pending answer stays collapsed after leaving the viewport until it comes near again", async t => {
  let release!: () => void
  const view = await openConversation(t, undefined, undefined, undefined, new Promise<void>(resolve => { release = resolve }))
  t.after(() => release())
  const article = view.turn(2)!
  const watchingArticle = () => [...view.watched].some(watch => watch.target === article)
  await view.near(2)
  assert.ok(watchingArticle())
  await view.leave(2)
  assert.equal(watchingArticle(), false, "an old intersection must not re-arm the article observer")
  assert.ok([...view.watched].some(watch => watch.target === article.querySelector("[data-answer-rest]")))
  await view.near(2)
  assert.ok(watchingArticle())
  await act(async () => { release() })
  await view.settle()
  assert.deepEqual(view.whole(), [2, 5])
  assert.equal(view.asked.filter(id => id === blobOf(21)).length, 1)
})

test("the first stored answer keeps the existing turn and prompt mounted", async t => {
  const view = await openConversation(t, undefined, undefined, undefined, undefined, true)
  const article = view.turn(5)!
  const prompt = article.querySelector("[data-turn-prompt]")
  assert.ok(prompt)
  assert.ok(!view.said(5).includes("Answer 5 begins"))
  await view.storeLatest()
  assert.ok(view.said(5).includes("Answer 5 begins"), "the stored answer arrived")
  assert.ok(view.turn(5) === article, "the reader's turn must stay mounted")
  assert.ok(article.querySelector("[data-turn-prompt]") === prompt, "the prompt anchor must survive")
})

test("row 2815: an answer far outside the pane lets go of its full rendering", async t => {
  const view = await openConversation(t)
  await view.near(2)
  assert.deepEqual(view.whole(), [2, 5])
  await view.leave(2)
  assert.deepEqual(view.whole(), [5])
  await view.near(2)
  assert.deepEqual(view.whole(), [2, 5])
  assert.equal(view.asked.filter(id => id === blobOf(21)).length, 1)
})

for (const meta of [false, true]) test(`row 2815: ${meta ? "Cmd" : "Ctrl"}+A selects complete answers for copy and releases them on collapse`, async t => {
  const view = await openConversation(t)
  const doc = view.page.doc
  await view.press("a", meta)
  const selection = doc.getSelection()!
  const copied = selection.toString()
  for (let n = 1; n <= 5; n++) {
    assert.ok(copied.includes(`Question ${n}`))
    assert.ok(copied.includes(`Answer ${n} ends`))
  }
  assert.doesNotMatch(copied, /Loading the rest/)
  await act(async () => {
    selection.removeAllRanges()
    doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
  })
  assert.deepEqual(view.whole(), [5])
})

test("row 2815: Copy during Select All waits for the full text", async t => {
  let release!: () => void
  const view = await openConversation(t, undefined, undefined, undefined, new Promise<void>(resolve => { release = resolve }))
  const nav = view.page.doc.defaultView!.navigator
  const copied: string[] = []
  const original = Object.getOwnPropertyDescriptor(nav, "clipboard")
  Object.defineProperty(nav, "clipboard", { configurable: true, value: { writeText: async (value: string) => { copied.push(value) } } })
  t.after(() => {
    if (original) Object.defineProperty(nav, "clipboard", original)
    else Reflect.deleteProperty(nav, "clipboard")
  })
  await view.press("a")
  await view.press("c")
  assert.equal(copied.length, 0)
  await act(async () => { release(); await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(copied.length, 1)
  assert.ok(copied[0]!.includes("Answer 1 ends"))
  assert.doesNotMatch(copied[0]!, /Loading the rest/)
})

test("row 2815: inline answers keep native Select All without watchers or extra reads", async t => {
  const view = await openConversation(t, undefined, undefined, undefined, undefined, true)
  assert.deepEqual(view.whole(), [1, 2, 3, 4, 5])
  const pane = view.page.doc.querySelector<HTMLElement>("[data-room-pane='agent-1'] .agent-terminal")!
  const selection = pane.ownerDocument.getSelection()!
  await act(async () => { pane.focus() })
  for (const metaKey of [true, false]) {
    await view.press("a", metaKey)
    assert.ok(selection.anchorNode === pane, "Select All stays in the conversation instead of focusing the prompt")
    const copied = selection.toString()
    assert.ok(copied.includes("Question 1") && copied.includes("Answer 5 ends"))
    await act(async () => { selection.removeAllRanges() })
  }
  assert.equal(view.watchers().size, 0)
  assert.equal(pane.querySelector("[data-answer-rest]"), null)
  assert.deepEqual(view.asked, [])
})

test("row 2815: loaded text stays in the document for native ranges after formatting is released", async t => {
  const view = await openConversation(t)
  assert.ok(view.said(4).includes("Answer 4 ends"), "prefetched answer")
  await view.near(2)
  await view.leave(2)
  assert.ok(view.said(2).includes("Answer 2 ends"), "previously visited answer")
  assert.doesNotMatch(view.said(2) + view.said(4), /Loading the rest/)
  const range = view.page.doc.createRange()
  range.setStartBefore(view.pane.querySelector("[data-turn-id=turn-2]")!)
  range.setEndAfter(view.pane.querySelector("[data-turn-id=turn-4]")!)
  const selection = view.page.doc.getSelection()!
  selection.removeAllRanges()
  selection.addRange(range)
  assert.ok(selection.toString().includes("Answer 2 ends"), "drag starts in the second answer")
  await view.near(4)
  assert.ok(selection.toString().includes("Answer 2 ends"))
  assert.ok(selection.toString().includes("Answer 4 ends"))
  assert.ok(!selection.toString().includes("Question 1"))
})

test("row 2815: beforeprint draws cached answers synchronously and requests missing answers", async t => {
  const view = await openConversation(t)
  const win = view.page.doc.defaultView!
  await act(async () => {
    win.dispatchEvent(new win.Event("beforeprint"))
    assert.ok(view.whole().includes(4))
  })
  await view.settle()
  assert.deepEqual(view.whole(), [1, 2, 3, 4, 5])
  await act(async () => { win.dispatchEvent(new win.Event("afterprint")) })
  assert.deepEqual(view.whole(), [5])
})

test("row 2815: browser Select All covers every answer", async t => {
  const view = await openConversation(t)
  const doc = view.page.doc
  await act(async () => {
    doc.getSelection()!.selectAllChildren(view.pane)
    doc.dispatchEvent(new doc.defaultView!.Event("selectionchange"))
  })
  await view.settle()
  for (let turn = 1; turn <= 5; turn++) assert.ok(doc.getSelection()!.toString().includes(`Answer ${turn} ends`))
})

test("row 2815: opening the context menu keeps the complete selection until Copy", async t => {
  const view = await openConversation(t)
  await view.press("a")
  const win = view.page.doc.defaultView!
  await act(async () => {
    view.pane.dispatchEvent(new win.MouseEvent("pointerdown", { button: 2, bubbles: true }))
  })
  assert.deepEqual(view.whole(), [1, 2, 3, 4, 5])
  assert.ok(win.getSelection()!.toString().includes("Answer 2 ends"))
})

test("row 2815: offline Select All and Copy keep the available text", async t => {
  let release!: () => void
  const view = await openConversation(t, undefined, undefined, undefined, new Promise<void>(resolve => { release = resolve }))
  t.after(() => release())
  await act(async () => { view.page.kernel.setStatus({ state: "reconnecting", reason: "connection lost" }) })
  await view.settle()
  await view.press("a")
  const doc = view.page.doc
  assert.ok(view.pane.querySelector("[data-answer-pending]"), "the disconnected reader still has missing text")
  assert.ok(doc.getSelection()!.toString().includes("Answer 4 ends"))
  assert.ok(doc.getSelection()!.toString().includes("Answer 2 begins"))
  const copy = new doc.defaultView!.KeyboardEvent("keydown", { key: "c", ctrlKey: true, cancelable: true, bubbles: true })
  await act(async () => { view.pane.dispatchEvent(copy) })
  assert.equal(copy.defaultPrevented, false)
})

test("row 2815: a read interrupted in flight resumes when the Room reconnects", async t => {
  let release!: () => void
  const view = await openConversation(t, undefined, undefined, undefined, new Promise<void>(resolve => { release = resolve }))
  await view.near(2)
  const asks = () => view.asked.filter(id => id === blobOf(21)).length
  assert.equal(asks(), 1)
  await act(async () => { view.page.kernel.setStatus({ state: "reconnecting", reason: "connection lost" }) })
  await act(async () => { release() })
  await view.settle()
  assert.equal(asks(), 1)
  assert.ok(!view.said(2).includes("Answer 2 ends"))
  await act(async () => { view.page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await view.settle()
  assert.equal(asks(), 2)
  assert.ok(view.said(2).includes("Answer 2 ends"))
})

test("row 2815: a read-only stripe and answer in one pane keep distinct observer margins", async t => {
  const view = await openConversation(t)
  const test = view.page.doc.createElement("span")
  view.pane.append(test)
  const stop = watchOutput(test, "240px 0px", () => {})
  const margins = () => new Set([...view.watched].filter(watch => watch.target === test || watch.target.matches("[data-answer-rest], [data-answer-text]"))
    .map(watch => (watch.observer as { options: IntersectionObserverInit }).options.rootMargin))
  assert.deepEqual(margins(), new Set(["240px 0px", "100% 0px"]))
  assert.ok(stop)
  stop()
  test.remove()
  assert.deepEqual(margins(), new Set(["100% 0px"]))
})

test("row 2815: reconnect starts a fresh read even after the last automatic try", async t => {
  const missing = new Set([blobOf(21)])
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const pass = async (ms: number) => {
    t.mock.timers.tick(ms)
    for (let i = 0; i < 20; i++) await new Promise(resolve => setImmediate(resolve))
  }
  try {
    const view = await openConversation(t, undefined, missing, pass)
    await view.near(2)
    for (let i = 0; i < 10; i++) await act(() => pass(5000))
    assert.match(view.said(2), /The rest of this answer could not be loaded/)
    await act(async () => { view.page.kernel.setStatus({ state: "reconnecting", reason: "connection lost" }) })
    await view.settle()
    missing.clear()
    await act(async () => { view.page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await view.settle()
    assert.ok(view.said(2).includes("Answer 2 ends"))
    assert.doesNotMatch(view.said(2), /The rest of this answer could not be loaded/)
  } finally { t.mock.timers.reset() }
})

async function windowedPane(t: TestContext) {
  const view = await openConversation(t, undefined, undefined, undefined, undefined, true, 240)
  const { pane, turn } = view
  const win = pane.ownerDocument.defaultView!
  Object.defineProperty(pane, "clientHeight", { value: 640 })
  const scrollToTurn = async (target: number) => {
    for (const article of pane.querySelectorAll<HTMLElement>("article[data-turn-id]")) {
      const n = Number(article.dataset.turnId!.slice(5))
      article.getBoundingClientRect = () => new win.DOMRect(0, (n - target) * 176, 800, 148)
    }
    await act(async () => {
      pane.dispatchEvent(new win.WheelEvent("wheel", { bubbles: true, deltaY: -120 }))
      pane.dispatchEvent(new win.Event("scroll"))
    })
  }
  await scrollToTurn(185)
  assert.ok(pane.querySelectorAll("article[data-turn-id]").length < 150)
  assert.equal(turn(1), null)
  return { ...view, win, scrollToTurn }
}

test("a windowed pane keeps the new reading place when a selection ends before the next scroll", async t => {
  const { pane, win, turn, scrollToTurn } = await windowedPane(t)
  const selection = pane.ownerDocument.getSelection()!
  const range = pane.ownerDocument.createRange()
  range.setStartBefore(pane)
  range.setEndAfter(turn(185)!)
  selection.removeAllRanges()
  selection.addRange(range)
  assert.ok(selection.containsNode(pane, true))
  await scrollToTurn(110)
  assert.ok(turn(1), "the selection must keep the entire pane mounted")
  const reading = turn(110)
  assert.ok(reading)
  selection.collapse(reading, 0)
  assert.ok(selection.isCollapsed)
  await act(async () => {
    pane.dispatchEvent(new win.WheelEvent("wheel", { bubbles: true, deltaY: -120 }))
  })
  assert.ok(turn(110) === reading, "resuming before scroll must not detach the visible turn")
  await scrollToTurn(109)
  assert.ok(turn(110) === reading)
  assert.equal(turn(185), null)
})

test("a windowed pane prints all inline turns before the browser takes its snapshot", async t => {
  const { win, turn } = await windowedPane(t)
  await act(async () => {
    win.dispatchEvent(new win.Event("beforeprint"))
    assert.ok(turn(1))
    win.dispatchEvent(new win.Event("afterprint"))
  })
})

test("a windowed pane includes distant inline turns in browser Select All", async t => {
  const { pane, win } = await windowedPane(t)
  const selection = pane.ownerDocument.getSelection()!
  await act(async () => {
    selection.selectAllChildren(pane)
    pane.ownerDocument.dispatchEvent(new win.Event("selectionchange"))
  })
  assert.ok(selection.toString().includes("Answer 1 ends"))
  assert.ok(selection.toString().includes("Answer 240 ends"))
})

test("a long pane retains the visible article across window moves and brings back distant prompts for Select All", async t => {
  const view = await windowedPane(t)
  const { pane, turn, scrollToTurn } = view
  const prompt = turn(140)!
  assert.ok(prompt)
  await scrollToTurn(140)
  assert.ok(turn(140) === prompt)
  await scrollToTurn(1)
  assert.ok(turn(1))
  assert.ok(turn(240))
  await scrollToTurn(180)
  assert.ok(turn(180))
  await view.press("a")
  assert.equal(pane.querySelectorAll("article[data-turn-id]").length, 240)
  assert.ok(pane.ownerDocument.getSelection()?.toString().includes("Question 1"))
})

test("the first wheel at the tail does not mount every prefetched turn before scrolling", async t => {
  await t.test("short newest turn fills the viewport with a 21-turn tail window", async sub => {
    const { pane, turn } = await openConversation(sub, undefined, undefined, undefined, undefined, true, 164, "initial")
    assert.ok(turn(164))
    assert.ok(turn(144))
    const mounted = pane.querySelectorAll("article[data-turn-id]").length
    assert.ok(mounted >= 20 && mounted <= 24, `expected 20-24 articles at short tail, got ${mounted}`)
    assert.equal(turn(1), null)
    await act(async () => { completePane(pane) })
    assert.ok(turn(1))
  })
  await t.test("stored long newest turn bounds tail window to 5 articles and copy expands all turns", async sub => {
    const { pane, turn } = await openConversation(sub, undefined, undefined, undefined, undefined, false, 164, "initial")
    assert.ok(turn(164))
    assert.ok(turn(160))
    const mounted = pane.querySelectorAll("article[data-turn-id]").length
    assert.ok(mounted <= 6, `expected <= 6 articles at tall tail, got ${mounted}`)
    assert.equal(turn(1), null)
    await act(async () => { pane.dispatchEvent(new pane.ownerDocument.defaultView!.Event("copy", { bubbles: true })) })
    assert.ok(turn(1), "copy must mount all turns instead of leaving distant turns unmounted")
  })
})

test("row 3409: revealing a pane after its newest long answer arrives snaps scrollTop to the tail before paint", async t => {
  let resolveBlob!: () => void
  const blobReady = new Promise<void>(resolve => { resolveBlob = resolve })
  const reply = longRow(51, "provider_output", answer(5))
  const turns = Array.from({ length: 5 }, (_, index) => {
    const n = index + 1
    const isLatest = n === 5
    return {
      turn_id: `turn-${n}`, prompt_id: `turn-${n}`, started_at_ms: n * 10, completed_at_ms: n * 10 + 1, lifecycle: "completed",
      user_prompt: { entry_index: n * 10, entry: { kind: "user_prompt", agent_id: "agent-1", text: `Question ${n}` } },
      entries: isLatest ? [reply.row] : [{ entry_index: n * 10 + 1, entry: { kind: "provider_output", agent_id: "agent-1", text: `Short ${n}` } }],
      blobs: isLatest ? [reply.blob] : [],
    }
  })
  const history = { SessionHistoryOutline: { agents: [{ agent_id: "agent-1", turns, next_cursor: undefined, prefetched_blobs: [] }] } }
  const page = await mount(t, {
    localKernelId: id("k1"),
    beforeStart: ({ kernel }: { readonly kernel: FakeKernel }) => {
      const send = kernel.send.bind(kernel)
      kernel.send = async <R,>(request: Parameters<typeof send>[0]): Promise<R> => {
        if ("GetSessionHistoryOutline" in request) return history as R
        if ("GetSessionHistoryBlobContent" in request) {
          await blobReady
          return { SessionHistoryBlobContent: reply.content } as R
        }
        if ("GetSessionHistoryBlobContents" in request) {
          await blobReady
          return { SessionHistoryBlobContents: { blobs: [reply.content] } } as R
        }
        const res = await send<Record<string, unknown>>(request)
        const view = (res as { SessionViewAttached?: Record<string, unknown> }).SessionViewAttached
        return (view ? { SessionViewAttached: { ...view, history } } : res) as R
      }
    },
  })
  const view = page.doc.defaultView as Window & typeof globalThis
  const prevRO = view.ResizeObserver
  const prevRaf = view.requestAnimationFrame
  const prevCancelRaf = view.cancelAnimationFrame
  const pendingRafs: FrameRequestCallback[] = []
  let rafId = 0
  view.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver
  view.requestAnimationFrame = (cb: FrameRequestCallback) => { pendingRafs.push(cb); return ++rafId }
  view.cancelAnimationFrame = () => {}
  t.after(() => {
    view.ResizeObserver = prevRO
    view.requestAnimationFrame = prevRaf
    view.cancelAnimationFrame = prevCancelRaf
  })
  await act(async () => { page.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await page.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  const pane = page.doc.querySelector<HTMLElement>("[data-room-pane='agent-1'] .agent-terminal")!
  assert.ok(pane.classList.contains("filling"), "pane stays hidden while opening reply blob is pending")
  let currentHeight = 11774
  Object.defineProperty(pane, "clientHeight", { configurable: true, get: () => 640 })
  Object.defineProperty(pane, "clientWidth", { configurable: true, get: () => 390 })
  Object.defineProperty(pane, "scrollHeight", { configurable: true, get: () => currentHeight })
  pane.scrollTop = 11774
  currentHeight = 95525
  pendingRafs.length = 0
  resolveBlob()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(pane.classList.contains("filling"), false, "pane reveals once full opening reply arrives")
  assert.equal(pane.scrollTop, 95525, "pane must snap to the expanded tail synchronously on the reveal commit before rAF/paint")
})

test("a 20-turn inline conversation stays unwindowed with all turns mounted", async t => {
  const { pane, turn } = await openConversation(t, undefined, undefined, undefined, undefined, true, 20, "initial")
  assert.equal(pane.querySelectorAll("article[data-turn-id]").length, 20, "short conversations must never be tail-windowed")
  assert.ok(turn(1), "turn 1 stays mounted and reachable on 20-turn inline pane")
})
