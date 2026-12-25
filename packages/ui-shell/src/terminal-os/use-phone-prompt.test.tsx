// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { ClientStorage } from "@chariox/terminal-domain"
import { usePhonePromptHeight } from "./phone-prompt-height.js"
import { followPromptBar } from "./phone-prompt-space.js"
import { usePhonePrompt } from "./use-phone-prompt.js"

test("the page and a window beside the prompt keep its height also when only its padding changes", async t => {
  const previous = { observer: window.ResizeObserver, media: window.matchMedia, frame: window.requestAnimationFrame, cancel: window.cancelAnimationFrame }
  const told: ((paddingOnly: boolean, height: number) => void)[] = []
  // As a browser does it: without the box option only a change of the content is told.
  window.ResizeObserver = class {
    constructor(private readonly tell: (entries: unknown[]) => void) {}
    observe(_: Element, options?: ResizeObserverOptions) {
      told.push((paddingOnly, height) => { if (!paddingOnly || options?.box === "border-box") this.tell([{ borderBoxSize: [{ blockSize: height, inlineSize: 390 }] }]) })
    }
    unobserve() {}
    disconnect() {}
  } as unknown as typeof ResizeObserver
  window.matchMedia = ((media: string) => ({ matches: media.includes("max-width"), media, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  window.requestAnimationFrame = (run: FrameRequestCallback) => setTimeout(() => run(performance.now()), 0) as unknown as number
  window.cancelAnimationFrame = id => clearTimeout(id)
  const host = document.body.appendChild(document.createElement("div"))
  host.className = "shell"
  const root = createRoot(host)
  const storage = { read: () => undefined, write: () => {} } as unknown as ClientStorage
  const kept = (selector: string) => host.querySelector<HTMLElement>(selector)!.style.getPropertyValue("--phone-prompt-height")
  const Shell = () => {
    const { bar } = usePhonePrompt(storage, "person-1")
    usePhonePromptHeight(bar)
    return <><div className="desktop" /><div className="panel" /><div className="prompt-bar" ref={bar} /></>
  }
  const settled = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  await act(async () => { root.render(<Shell />) })
  const leave = followPromptBar(host.querySelector<HTMLElement>(".panel"))
  t.after(async () => { leave?.(); await act(async () => root.unmount()); host.remove(); window.ResizeObserver = previous.observer; window.matchMedia = previous.media; window.requestAnimationFrame = previous.frame; window.cancelAnimationFrame = previous.cancel })
  told.forEach(tell => tell(false, 64)); await settled()
  assert.deepEqual([kept(".desktop"), kept(".panel")], ["64px", "64px"])
  told.forEach(tell => tell(true, 52)); await settled()
  assert.deepEqual([kept(".desktop"), kept(".panel")], ["52px", "52px"])
})
