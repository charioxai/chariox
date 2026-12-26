// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2222: Notification banners use message-place.ts so they never cover top-right window controls at 1440px or Inbox tabs at 390px.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId } from "@chariox/terminal-domain"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { useMessagePlace } from "./message-place.js"
import { NotificationBanners, type BannerTargets } from "./notification-banner.js"

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const entry = (id: string) => ({
  key: `k1:${id}`,
  kernel: { id: "k1", name: "studio" },
  answerable: true,
  card: {
    kind: "needs_you", id, cardId: id, snoozedUntilMs: null, roomId: "r1",
    origin: { kind: "room_agent", label: "Writer · moving_house", appId: null, appName: null, agentId: "a1", agentName: "Writer", roomTitle: "moving_house", itemTarget: null },
    interaction: { id, kind: "decision", cardType: "card_action", title: "Moving day", message: "Which day shall I book the van?", askerName: "Writer", requestedAtMs: 1_700_000_000_000, choices: [] },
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

test("row 2222: desktop 1440px notification banner avoids top-right window controls and left tabs", async t => {
  const shell = document.body.appendChild(document.createElement("div"))
  shell.className = "shell"
  const desktopRect = box(364, 34, 1076, 790)
  const windowControlsRect = box(1332, 38, 96, 28)
  const tabsRect = box(390, 74, 270, 32)
  const bannerWidth = 392, bannerHeight = 92

  const origRect = window.Element.prototype.getBoundingClientRect
  window.Element.prototype.getBoundingClientRect = function (this: HTMLElement) {
    if (this === shell) return box(0, 0, 1440, 900)
    if (this.classList.contains("desktop")) return desktopRect
    if (this.classList.contains("win-ctrl")) return windowControlsRect
    if (this.getAttribute("role") === "tab") return tabsRect
    if (this.classList.contains("notification-banner-layer")) {
      const left = this.style.left ? parseFloat(this.style.left) : 1440 - bannerWidth - 12
      const top = this.style.top ? parseFloat(this.style.top) : 44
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
      <main className="desktop">
        <button type="button" className="win-ctrl">Close</button>
        <button type="button" role="tab">Inbox</button>
      </main>
      <NotificationBanners waiting={waiting} entries={[entry("q1")]} loadedKernels={loadedKernels} doNotDisturb={false} quietKernels={quietKernels} hidden={false} compact={false} targets={targets} />
    </>,
  ))

  const layer = shell.querySelector<HTMLElement>(".notification-banner-layer")
  assert.ok(layer, "notification banner layer renders")
  assert.ok(layer.style.left && layer.style.top, "banner is placed via message-place.ts")
  const placed = layer.getBoundingClientRect()
  assert.equal(meets(placed, windowControlsRect), false, `banner ${JSON.stringify(placed)} must not overlap top-right window controls`)
  assert.equal(meets(placed, tabsRect), false, `banner ${JSON.stringify(placed)} must not overlap Inbox tabs`)
})

test("row 2222: phone 390px notification banner clears phone controls and Notification Center Inbox tabs", async t => {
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
  assert.ok(layer.style.top, "banner is placed via message-place.ts")
  const placed = layer.getBoundingClientRect()
  assert.equal(meets(placed, phoneControlsRect), false, `banner ${JSON.stringify(placed)} must not overlap phone controls`)
  assert.equal(meets(placed, tabsRect), false, `banner ${JSON.stringify(placed)} must not overlap Inbox tabs`)
  assert.equal(meets(placed, cardRect), false, `banner ${JSON.stringify(placed)} must not overlap question card`)
})

test("row 2222: toast message placement avoids an active notification banner", async t => {
  const shell = document.body.appendChild(document.createElement("div"))
  shell.className = "shell"
  const bannerRect = box(304, 8, 392, 92)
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
