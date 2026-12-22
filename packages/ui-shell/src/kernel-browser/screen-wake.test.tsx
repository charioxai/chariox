// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act, useRef } from "react"
import { openMirror2RegionSurface } from "../kernel/browser-mirror2-region-surface.js"
import { pageHoldsScreen, useScreenWake } from "./screen-wake.js"

function setup() {
  const dom = new JSDOM("<!doctype html><body></body>", { pretendToBeVisual: true })
  const view = dom.window as unknown as Window & typeof globalThis
  const before = new Map(["window", "document", "IS_REACT_ACT_ENVIRONMENT"].map(key => [key, Object.getOwnPropertyDescriptor(globalThis, key)]))
  Object.assign(globalThis, { window: view, document: view.document, IS_REACT_ACT_ENVIRONMENT: true })
  const restore = () => {
    for (const [key, old] of before) if (old) Object.defineProperty(globalThis, key, old); else delete (globalThis as Record<string, unknown>)[key]
    dom.window.close()
  }
  return { view, restore }
}

test("row 1524: a playing page keeps the screen on only while it plays and is seen", async t => {
  const { view, restore } = setup()
  t.after(restore)
  let hidden = false, refuse = false, asked = 0
  const held = new Set<object>()
  Object.defineProperty(view.document, "hidden", { get: () => hidden })
  Object.defineProperty(view.navigator, "wakeLock", { value: { request: async (kind: string) => {
    assert.equal(kind, "screen")
    asked += 1
    if (refuse) throw new Error("refused")
    const lock = { released: false, async release() { lock.released = true; held.delete(lock) } }
    held.add(lock)
    return lock
  } } })
  const show = (value: boolean) => act(async () => {
    hidden = !value
    // The browser takes the lock back by itself when the document hides.
    if (hidden) for (const lock of [...held]) await (lock as { release(): Promise<void> }).release()
    view.document.dispatchEvent(new view.Event("visibilitychange"))
  })
  function Page({ playing }: { playing: boolean }) {
    const host = useRef<HTMLDivElement>(null)
    useScreenWake(host, playing)
    return <div ref={host} />
  }
  const { createRoot } = await import("react-dom/client")
  const root = createRoot(view.document.body.appendChild(view.document.createElement("div")))
  const play = (playing: boolean) => act(async () => { root.render(<Page playing={playing} />) })

  await play(false)
  assert.equal(asked, 0, "a silent page asks for nothing")
  await play(true)
  assert.equal(held.size, 1)
  await play(false)
  assert.equal(held.size, 0, "the end of the video lets the screen sleep")

  await play(true)
  await show(false)
  assert.equal(held.size, 0)
  await show(true)
  assert.equal(held.size, 1, "seen again")

  refuse = true
  await show(false)
  asked = 0
  await show(true)
  assert.deepEqual([asked, held.size], [1, 0], "a refusal is not asked again at once")
  refuse = false
  await show(false)
  await show(true)
  await act(async () => { root.unmount() })
  assert.equal(held.size, 0, "a page that goes away holds nothing")
})

test("row 1524: only a live page that plays holds the screen", () => {
  assert.equal(pageHoldsScreen("mirror", true, false), true, "a muted video")
  assert.equal(pageHoldsScreen("mirror", false, false), false)
  assert.equal(pageHoldsScreen("video", true, false), false, "what the mirror said before does not count")
  assert.equal(pageHoldsScreen("video", false, true), true)
  for (const mode of ["recovering", "unavailable", null] as const) assert.equal(pageHoldsScreen(mode, true, true), false)
})

test("row 1524: a page's canvas painted through a video does not count as a playing video here", async t => {
  const { view, restore } = setup()
  t.after(restore)
  const events: string[] = []
  const media = view.HTMLMediaElement.prototype
  media.play = async function () { this.dispatchEvent(new view.Event("playing")) }
  media.pause = () => {}
  view.HTMLCanvasElement.prototype.getContext = (() => null) as never
  view.HTMLCanvasElement.prototype.captureStream = (() => ({ getTracks: () => [] })) as never
  const canvas = view.document.body.appendChild(view.document.createElement("canvas"))
  let video!: HTMLVideoElement
  const surface = await openMirror2RegionSurface(canvas, [200, 100], view.document, (_doc, target) => {
    video = target as HTMLVideoElement
    // Chromium's own screen hold follows these two events.
    for (const name of ["playing", "pause"]) target.addEventListener(name, () => events.push(name))
    return () => {}
  })
  await video.play()
  assert.deepEqual(events.slice(-2), ["playing", "pause"])
  surface.close()
})
