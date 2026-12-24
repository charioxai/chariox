// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { PhoneBrowserPages } from "./phone-browser-pages.js"
import { windowPreview } from "../terminal-os/window-preview.js"
import { watchElement } from "./watched.js"

type Props = Parameters<typeof PhoneBrowserPages>[0]

/** The test page counts as hidden; a person looks at this one. */
function showDocument(t: TestContext) {
  Object.defineProperty(document, "hidden", { configurable: true, value: false })
  t.after(() => { delete (document as { hidden?: boolean }).hidden })
}

test("row 2283: the open tab list shows one picture of a page with a canvas and asks for no further frame", async t => {
  showDocument(t)
  const previousAct = (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const mount = document.body.appendChild(document.createElement("div"))
  const root = createRoot(mount)
  let copies = 0
  const canvasPrototype = window.HTMLCanvasElement.prototype
  const getContext = canvasPrototype.getContext
  const { requestAnimationFrame, cancelAnimationFrame } = window
  window.requestAnimationFrame = callback => window.setTimeout(() => callback(performance.now()), 5)
  window.cancelAnimationFrame = id => window.clearTimeout(id)
  canvasPrototype.getContext = (() => ({ drawImage() { copies++ } })) as unknown as typeof getContext
  t.after(async () => {
    await act(async () => root.unmount())
    canvasPrototype.getContext = getContext
    window.requestAnimationFrame = requestAnimationFrame
    window.cancelAnimationFrame = cancelAnimationFrame
    mount.remove()
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = previousAct
  })
  const tab = { tab_id: "tab-1", title: "Film", url: "https://film.example/" }
  const controller = { current: { tab }, tabs: [tab], closing: new Set<string>(), busy: false, agentIn: () => null } as unknown as Props["controller"]
  const shown: boolean[] = []
  const noop = () => {}
  const onListShown = (value: boolean) => { shown.push(value) }
  await act(async () => root.render(
    <section className="kernel-browser-window" data-phone="true">
      <div className="kernel-browser-page-surface" data-browser-tab="tab-1"><canvas width={320} height={180} /></div>
      <PhoneBrowserPages addressRef={{ current: null }} url={tab.url} editing={false} loading={false} headerAvailable controller={controller} historyAvailable={false} session={null} label={() => "Film"}
        onUrlChange={noop} onUrlFocus={noop} onUrlBlur={noop} onSubmit={noop} onHistory={noop} onReload={noop} onNewTab={noop} onSelectTab={noop} onCloseTab={noop} onListShown={onListShown} />
    </section>,
  ))
  assert.deepEqual(shown, [])
  await act(async () => mount.querySelector<HTMLButtonElement>("[data-phone-browser-tabs]")!.click())
  const preview = document.querySelector("[data-preview-tab='tab-1'] canvas")
  assert.ok(preview, "the list shows the page")
  assert.equal(copies, 1)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
  assert.equal(copies, 1, "a list at rest draws nothing")
  assert.deepEqual(shown, [true], "the page is told that the list covers it")
  mount.querySelector("canvas")!.width = 640
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  assert.equal(copies, 1, "and follows no change of a page nobody sees")
  await act(async () => document.querySelector<HTMLButtonElement>(".phone-browser-tile-open")!.click())
  assert.deepEqual(shown, [true, false], "the page is seen again once the list is gone")
})

test("row 2283: a page behind a sheet is unwatched, the shown Tab of a hidden view stays watched", t => {
  showDocument(t)
  const element = document.body.appendChild(document.createElement("div"))
  let covered = false
  const watch = watchElement(element, { retain: () => true, covered: () => covered })
  const heard: boolean[] = []
  watch.subscribe(value => heard.push(value))
  assert.equal(watch.value, true)
  covered = true; watch.refresh()
  assert.equal(watch.value, false)
  covered = false; watch.refresh()
  assert.equal(watch.value, true)
  assert.deepEqual(heard, [false, true])
  watch.close(); element.remove()
})

test("row 2283: a still picture holds a video's frame and never its live stream", t => {
  const source = document.body.appendChild(document.createElement("div")), surface = document.body.appendChild(document.createElement("div"))
  const video = source.appendChild(document.createElement("video"))
  video.style.objectFit = "fill"; video.className = "film"
  const stream = {} as MediaStream
  for (const [name, value] of Object.entries({ srcObject: stream, videoWidth: 320, videoHeight: 180, readyState: 4 })) Object.defineProperty(video, name, { configurable: true, value })
  const drawn: unknown[] = []
  const canvasPrototype = window.HTMLCanvasElement.prototype, { getContext, toDataURL } = canvasPrototype
  canvasPrototype.getContext = (() => ({ drawImage(image: unknown) { drawn.push(image) } })) as unknown as typeof getContext
  canvasPrototype.toDataURL = function () { return `data:image/webp,${this.width}x${this.height}` }
  const mediaPrototype = window.HTMLMediaElement.prototype, { play } = mediaPrototype
  mediaPrototype.play = async () => {}
  t.after(() => { Object.assign(canvasPrototype, { getContext, toDataURL }); mediaPrototype.play = play; source.remove(); surface.remove() })
  const preview = windowPreview(source, surface, { still: true })
  assert.equal(surface.querySelector("video"), null)
  // An image: Chrome paints no canvas in the copied page, which runs no script.
  const frame = surface.querySelector<HTMLImageElement>("img.film")
  assert.ok(frame, "the frame stands where the video stood")
  assert.deepEqual([frame.src, frame.style.objectFit], ["data:image/webp,320x180", "fill"])
  assert.deepEqual(drawn, [video])
  preview.close()
  assert.equal(surface.childNodes.length, 0)
})
