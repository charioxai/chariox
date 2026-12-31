// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3295: On desktop, notifications always come, stand and leave at the top right under the top line,
// never moving to the middle or jumping while standing; closing immediately frees underlying controls.
// On phone they stay at the top; short messages (row 2023) keep message-place.ts and avoid active banners.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId } from "@chariox/terminal-domain"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { useMessagePlace } from "./message-place.js"
import { NotificationBanners, type BannerTargets } from "./notification-banner.js"
import { notificationBannerStyles } from "./notification-banner-styles.js"

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const entry = (id: string, title = `Moving day ${id}`) => ({
  key: `k1:${id}`,
  kernel: { id: "k1", name: "studio" },
  answerable: true,
  card: {
    kind: "needs_you", id, cardId: id, snoozedUntilMs: null, roomId: "r1",
    origin: { kind: "room_agent", label: "Writer · moving_house", appId: null, appName: null, agentId: "a1", agentName: "Writer", roomTitle: "moving_house", itemTarget: null },
    interaction: { id, kind: "decision", cardType: "card_action", title, message: "Which day shall I book the van?", askerName: "Writer", requestedAtMs: 1_700_000_000_000, choices: [] },
  },
}) as unknown as InboxEntry

const box = (left: number, top: number, width: number, height: number) => ({
  left, top, width, height, right: left + width, bottom: top + height, x: left, y: top, toJSON: () => ({}),
}) as DOMRect

const meets = (a: { left: number; top: number; right: number; bottom: number }, b: { left: number; top: number; right: number; bottom: number }) =>
  a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom

const quietKernels = new Set<KernelId>()
const loadedKernels = new Set(["k1" as KernelId])
const waiting = [{ entries: [], loadedKernels, doNotDisturb: false, quietKernels }]
const targets = {} as BannerTargets

test("row 3295: desktop notification stays fixed at top right despite buttons, menu, Browser, resize, and consecutive banners", async t => {
  const shell = document.body.appendChild(document.createElement("div"))
  shell.className = "shell"
  let shellWidth = 1440
  const bannerWidth = 392, bannerHeight = 92
  const ends: (() => void)[] = []

  const origRect = window.Element.prototype.getBoundingClientRect
  const origAnimations = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "getAnimations")
  Object.defineProperty(window.HTMLElement.prototype, "getAnimations", {
    configurable: true,
    value: () => [{ finished: new Promise<void>(done => { ends.push(done) }) }],
  })
  window.Element.prototype.getBoundingClientRect = function (this: HTMLElement) {
    if (this === shell) return box(0, 0, shellWidth, 900)
    if (this.classList.contains("desktop")) return box(64, 34, shellWidth - 64, 866)
    if (this.classList.contains("win-ctrl")) return box(shellWidth - 108, 38, 96, 28)
    if (this.getAttribute("role") === "menu") return box(shellWidth - 260, 40, 220, 180)
    if (this.tagName === "IFRAME" || this.tagName === "CANVAS") return box(shellWidth - 520, 34, 520, 640)
    if (this.classList.contains("notification-banner-layer")) {
      const left = this.style.left ? parseFloat(this.style.left) : shellWidth - Math.min(bannerWidth, shellWidth - 24) - 12
      const top = this.style.top ? parseFloat(this.style.top) : 44
      return box(left, top, Math.min(bannerWidth, shellWidth - 24), bannerHeight)
    }
    return box(0, 0, 0, 0)
  }
  const root = createRoot(shell)
  t.after(async () => {
    for (const done of ends.splice(0)) done()
    await act(async () => root.unmount())
    shell.remove()
    window.Element.prototype.getBoundingClientRect = origRect
    if (origAnimations) Object.defineProperty(window.HTMLElement.prototype, "getAnimations", origAnimations)
    else delete (window.HTMLElement.prototype as { getAnimations?: unknown }).getAnimations
  })

  await act(async () => root.render(
    <>
      <main className="desktop">
        <button type="button" className="win-ctrl">Close</button>
        <div role="menu"><button type="button" role="menuitem">Open</button></div>
        <iframe title="Browser" />
        <canvas />
      </main>
      <NotificationBanners
        waiting={waiting}
        entries={[entry("q1", "First notice"), entry("q2", "Second notice")]}
        loadedKernels={loadedKernels}
        doNotDisturb={false}
        quietKernels={quietKernels}
        hidden={false}
        compact={false}
        targets={targets}
      />
    </>,
  ))

  const firstLayer = shell.querySelector<HTMLElement>("[data-notification-banner-layer]")
  assert.ok(firstLayer, "first notification banner layer renders")
  assert.equal(firstLayer.style.left, "", "desktop notification must not receive inline left from message-place.ts")
  assert.equal(firstLayer.style.top, "", "desktop notification must not receive inline top from message-place.ts")
  assert.equal(firstLayer.style.right, "", "desktop notification must not override CSS top-right anchor")
  assert.equal(firstLayer.dataset.compact, undefined)
  const firstRect = firstLayer.getBoundingClientRect()
  assert.equal(firstRect.right, 1440 - 12, "first notification anchors at top right")
  assert.equal(firstRect.top, 44, "first notification sits directly under the top line")

  // Narrowing the window while standing never sets inline placement or jumps away from top right.
  shellWidth = 900
  await act(async () => {
    window.dispatchEvent(new window.Event("resize"))
    await new Promise(resolve => setTimeout(resolve, 350))
  })
  assert.equal(firstLayer.style.left, "", "narrowing window must not inject inline left")
  assert.equal(firstLayer.style.top, "", "narrowing window must not inject inline top")
  assert.equal(firstLayer.getBoundingClientRect().right, 900 - 12, "notification stays anchored at top right after resize")

  // Closing the first notification marks its leaving copy inert and non-interactive while the second arrives at the same top-right place.
  const closeButton = firstLayer.querySelector<HTMLButtonElement>("[data-action='close-notification-banner']")
  assert.ok(closeButton, "close button renders")
  await act(async () => { closeButton.click() })

  const leaving = shell.querySelector<HTMLElement>(".notification-banner-layer[data-leaving]")
  assert.ok(leaving, "closed first notification leaves in place")
  assert.equal(leaving.inert, true, "leaving notification is inert")
  assert.equal(leaving.style.left, "", "leaving notification stays at CSS top right without inline left")
  assert.equal(leaving.style.top, "", "leaving notification stays at CSS top right without inline top")
  assert.match(
    notificationBannerStyles,
    /\.notification-banner-layer\[data-leaving\][\s\S]*?\.notification-banner\s*\{[^}]*pointer-events:\s*none;/,
    "leaving notification banner disables pointer-events immediately so underlying top-right buttons are reachable as soon as it is closed",
  )

  const secondLayer = shell.querySelector<HTMLElement>("[data-notification-banner-layer]")
  assert.ok(secondLayer, "second notification renders immediately after closing first")
  assert.equal(secondLayer.querySelector("[data-banner-title]")?.textContent, "Second notice")
  assert.equal(secondLayer.style.left, "", "second notification uses CSS top right without inline left")
  assert.equal(secondLayer.style.top, "", "second notification uses CSS top right without inline top")
  assert.equal(secondLayer.getBoundingClientRect().right, 900 - 12, "second notification arrives at the exact same top-right edge")

  // Close the second notification and finish leaving animations so underlying buttons are completely clear.
  await act(async () => {
    secondLayer.querySelector<HTMLButtonElement>("[data-action='close-notification-banner']")!.click()
  })
  await act(async () => {
    for (const done of ends.splice(0)) done()
  })
  assert.equal(shell.querySelector(".notification-banner-layer"), null, "no notification layer remains after closing both")
})

test("row 3295: phone 390px notification stays anchored at the top via compact CSS without message-place.ts", async t => {
  const shell = document.body.appendChild(document.createElement("div"))
  shell.className = "shell"
  const desktopRect = box(0, 0, 390, 780)
  const phoneControlsRect = box(8, 8, 374, 44)
  const tabsRect = box(16, 60, 358, 44)
  const cardRect = box(16, 152, 358, 160)
  const bannerWidth = 374, bannerHeight = 96

  const origRect = window.Element.prototype.getBoundingClientRect
  window.Element.prototype.getBoundingClientRect = function (this: HTMLElement) {
    if (this === shell) return box(0, 0, 390, 844)
    if (this.classList.contains("desktop")) return desktopRect
    if (this.classList.contains("phone-controls")) return phoneControlsRect
    if (this.getAttribute("role") === "tab") return tabsRect
    if (this.classList.contains("center-card")) return cardRect
    if (this.classList.contains("notification-banner-layer")) {
      const left = this.style.left ? parseFloat(this.style.left) : 8
      const top = this.style.top ? parseFloat(this.style.top) : 52
      return box(left, top, bannerWidth, bannerHeight)
    }
    return box(0, 0, 0, 0)
  }
  const root = createRoot(shell)
  t.after(async () => {
    await act(async () => root.unmount())
    shell.remove()
    window.Element.prototype.getBoundingClientRect = origRect
  })

  await act(async () => root.render(
    <>
      <div className="phone-controls" />
      <main className="desktop">
        <button type="button" role="tab">Inbox</button>
        <article className="center-card">Moving day: Which day shall I book the van?</article>
      </main>
      <NotificationBanners waiting={waiting} entries={[entry("q2")]} loadedKernels={loadedKernels} doNotDisturb={false} quietKernels={quietKernels} hidden={false} compact targets={targets} />
    </>,
  ))

  const layer = shell.querySelector<HTMLElement>(".notification-banner-layer")
  assert.ok(layer, "notification banner layer renders")
  assert.equal(layer.dataset.compact, "true", "phone banner uses compact top layout")
  assert.equal(layer.style.left, "", "phone banner must not receive inline left from message-place.ts")
  assert.equal(layer.style.top, "", "phone banner must not receive inline top from message-place.ts")
  assert.equal(layer.style.right, "", "phone banner must not override CSS right anchor")
})

test("row 2023 / 3295: short toast message placement still avoids an active notification banner", async t => {
  const shell = document.body.appendChild(document.createElement("div"))
  shell.className = "shell"
  const bannerRect = box(596, 44, 392, 92)
  const origRect = window.Element.prototype.getBoundingClientRect
  window.Element.prototype.getBoundingClientRect = function (this: HTMLElement) {
    if (this === shell || this.classList.contains("desktop")) return box(0, 0, 1000, 700)
    if (this.hasAttribute("data-notification-banner")) return bannerRect
    if (this.classList.contains("toast")) return box(parseFloat(this.style.left) || 0, parseFloat(this.style.top) || 0, 300, 44)
    return box(0, 0, 0, 0)
  }
  const root = createRoot(shell)
  t.after(async () => {
    await act(async () => root.unmount())
    shell.remove()
    window.Element.prototype.getBoundingClientRect = origRect
  })

  const ToastProbe = () => {
    const ref = useRef<HTMLDivElement>(null)
    useMessagePlace(ref, true)
    return <div ref={ref} className="toast" />
  }
  await act(async () => root.render(
    <>
      <main className="desktop" />
      <div className="notification-banner-layer"><div className="notification-banner" data-notification-banner /></div>
      <ToastProbe />
    </>,
  ))

  const toast = shell.querySelector<HTMLElement>(".toast")!
  const placed = toast.getBoundingClientRect()
  assert.equal(meets(placed, bannerRect), false, `toast ${JSON.stringify(placed)} must not overlap active notification banner`)
})
