// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useRef, useState } from "react"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import type { KernelBrowserInput } from "../kernel/kernel-types-kernel-browser.js"
import type { ChromePopup } from "./controller.js"
import { supportsWarmOmniboxList } from "./mirror-policy.js"
import { attachBrowserDisplay } from "./display.js"
import { browserInputPoint } from "./input.js"
import { bindBrowserCanvasInput } from "./canvas-text-input.js"
import { browserFailureReason } from "./diagnostics.js"
import { abortableWait, isDisplayUnavailableError, waitForReadiness, waitUntilDisplayReady, type DisplayReadiness } from "./display-readiness.js"
import { isRetiredDisplayReference } from "@chariox/kernel-transport/browser-kernel-errors"
import { browserInputRefused } from "./failure-wording.js"
import { bindBrowserCanvasWheel } from "./canvas-wheel-input.js"

/** protocol 530: the kernel Chrome window's own popups (menus, the omnibox
 * dropdown, extension popups and bubbles), each streamed as a `browser_auxiliary` region and
 * painted over the native window box where Chrome shows it. `scale` maps the window's CSS px
 * to this box. The kernel retires a popup's stream when it closes or changes size. */
/** BUX-5: Chrome's tab hover card (a title and domain below the Tab under the pointer) is a popup of the window like a menu is.
 * Chrome hides it when the pointer leaves; the viewer never forwards hover, so a card left by the last click stayed over the
 * address bar. It is a small box that starts just under the tab strip: menus, the omnibox list and the tab search are taller,
 * wider or lower, and are kept. */
export const TAB_STRIP_HEIGHT = 41
export function isTabHoverCard(popup: ChromePopup): boolean {
  return popup.y >= TAB_STRIP_HEIGHT - 4 && popup.y <= TAB_STRIP_HEIGHT + 16 && popup.height > 0 && popup.height <= 150 && popup.width <= 420
}

export const ChromePopups = memo(function ChromePopups({ popups, scale, ...props }: {
  client: UserAppKernelClient; tabId: string; generation: number; deviceScaleFactor: 1 | 2; windowGeneration: number
  popups: ChromePopup[]; scale: number; displayReady?: DisplayReadiness; onInputError(message: string): void; onReply?(reply: unknown, input: KernelBrowserInput): void
}) {
  return <>{popups.filter(popup => !isTabHoverCard(popup)).map(popup => <ChromePopupView key={popup.auxiliary_id} {...props} popup={popup} scale={scale} />)}</>
})

/** A popup that just closed or changed size (the omnibox list grows as suggestions arrive; a new
 * popup replaces it) took nothing (stale reference): no lasting notice, the person clicks again. */
export function popupInputNotice(reason: string): string | null {
  return /stale_reference/.test(reason) ? null : browserInputRefused(reason)
}

type PopupDisplay = { next(): Promise<boolean>; close(options?: { preserveFrame?: boolean; suspend?: boolean; skipRemote?: boolean }): Promise<void> }
/** Review c#368 P2: a failed popup stream reattaches while the kernel still lists that exact popup (the
 * view unmounts when it goes); while it is down the box is hidden and input has no display to reach. */
export async function followPopupDisplay<D extends PopupDisplay>(attach: () => Promise<D>, live: () => boolean,
  show: (display: D | undefined, painted: boolean) => void, wait = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms)),
  options: { ready?: DisplayReadiness; waitUntilReady?: () => Promise<void>; signal?: AbortSignal } = {}) {
  for (let delay = 250; live(); delay = Math.min(4000, delay * 2)) {
    if (options.ready && !options.ready.value) {
      await waitForReadiness(options.ready, options.signal)
      if (!live()) return
      delay = 250
      continue
    }
    let display: D | undefined, unavailableDisplay = false, retiredDisplay = false
    try {
      display = await attach()
      if (live()) show(display, false)
      while (live()) if (await display.next() && live()) { show(display, true); delay = 250 }
    } catch (error) {
      unavailableDisplay = (options.ready !== undefined && !options.ready.value) || isDisplayUnavailableError(error)
      retiredDisplay = isRetiredDisplayReference(error)
    } finally { if (live()) show(undefined, false); await display?.close(unavailableDisplay || retiredDisplay ? { skipRemote: true } : undefined).catch(() => {}) }
    if (!live()) return
    if (unavailableDisplay) {
      if (options.waitUntilReady) await options.waitUntilReady()
      else if (options.ready) await waitForReadiness(options.ready, options.signal)
      else await wait(4000)
      delay = 250
    } else {
      await wait(delay)
    }
  }
}

const ChromePopupView = memo(function ChromePopupView({ client, tabId, generation, deviceScaleFactor, windowGeneration, popup, scale, displayReady, onInputError, onReply }: {
  client: UserAppKernelClient; tabId: string; generation: number; deviceScaleFactor: 1 | 2; windowGeneration: number; popup: ChromePopup; scale: number
  displayReady?: DisplayReadiness; onInputError(message: string): void; onReply?(reply: unknown, input: KernelBrowserInput): void
}) {
  const auxiliaryId = popup.auxiliary_id
  // Shown from its first painted frame: never an empty box over the page.
  const [painted, setPainted] = useState(false)
  // The omnibox list's stream keeps its grown size while the kernel reports the live list: the box clips it.
  const [streamHeight, setStreamHeight] = useState<number | null>(null)
  const canvas = useRef<HTMLCanvasElement>(null), inputError = useRef(onInputError), replied = useRef(onReply)
  inputError.current = onInputError
  replied.current = onReply
  const visible = painted && popup.height > 0
  useEffect(() => {
    if (!visible && canvas.current && canvas.current.ownerDocument.activeElement === canvas.current) canvas.current.blur()
  }, [visible])
  useEffect(() => {
    const screen = canvas.current!
    let active = true, display: Awaited<ReturnType<typeof attachBrowserDisplay>> | undefined
    const abort = new AbortController()
    const send = (input: KernelBrowserInput) => {
      void display?.input(input).then(reply => { if (active && supportsWarmOmniboxList(client.localDaemonProtocolVersion)) replied.current?.(reply, input) }).catch(error => { const notice = popupInputNotice(browserFailureReason(error)); if (active && notice) inputError.current(notice) })
    }
    const releaseKeys = bindBrowserCanvasInput(screen, send, client.localDaemonProtocolVersion)
    const releaseWheel = bindBrowserCanvasWheel(screen, send, () => display?.viewport ?? null)
    const click = (event: MouseEvent) => {
      const viewport = display?.viewport
      if (!event.isTrusted || event.button !== 0 || !viewport) return
      const point = browserInputPoint(screen.getBoundingClientRect(), event.clientX, event.clientY, viewport)
      if (point) send({ kind: "click", ...point })
    }
    const mouseDown = (event: MouseEvent) => { if (event.button === 1) event.preventDefault() }
    const auxClick = (event: MouseEvent) => { if (event.button === 1) event.preventDefault() }
    const menu = (event: MouseEvent) => event.preventDefault()
    screen.addEventListener("mousedown", mouseDown)
    screen.addEventListener("auxclick", auxClick)
    screen.addEventListener("click", click)
    screen.addEventListener("contextmenu", menu)
    void followPopupDisplay(() => attachBrowserDisplay(client, { tab_id: tabId, generation, device_scale_factor: deviceScaleFactor, target: { kind: "browser_auxiliary", window_generation: windowGeneration, auxiliary_id: auxiliaryId } }, screen),
      () => active, (current, painted) => { display = current; setPainted(painted); setStreamHeight(current?.viewport?.height ?? null) },
      ms => abortableWait(ms, abort.signal),
      { ready: displayReady, signal: abort.signal, waitUntilReady: () => waitUntilDisplayReady({ client, ready: displayReady, requireWindow: true, signal: abort.signal, active: () => active }) })
    return () => { active = false; abort.abort(); screen.removeEventListener("mousedown", mouseDown); screen.removeEventListener("auxclick", auxClick); screen.removeEventListener("click", click); screen.removeEventListener("contextmenu", menu); releaseKeys(); releaseWheel(); void display?.close().catch(() => {}) }
  }, [client, tabId, generation, deviceScaleFactor, windowGeneration, auxiliaryId, displayReady])
  // Protocol 540: a warm omnibox list (no visible height) keeps its stream; nothing of it shows.
  return <div className="kernel-browser-popup" data-painted={painted || undefined} data-warm={popup.height === 0 || undefined}
    style={{ left: popup.x * scale, top: popup.y * scale, width: popup.width * scale, height: popup.height * scale }}>
    <canvas ref={canvas} className="kernel-browser-band" tabIndex={visible ? 0 : -1} aria-hidden={!visible || undefined} role="img" aria-label="Browser menu"
      style={streamHeight && streamHeight > popup.height ? { height: streamHeight * scale } : undefined} />
  </div>
})
