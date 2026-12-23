// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1912: a notification banner goes out with movement, as it came in, and holds nothing while it does.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId } from "@chariox/terminal-domain"
import type { InboxEntry } from "./data/use-person-inbox.js"
import { phoneBrowserStyles } from "../kernel-browser/phone-browser-pages.js"
import { screenshotStyles } from "../styles/screenshot.js"
import { NotificationBanners, type BannerTargets } from "./notification-banner.js"
import { notificationBannerStyles } from "./notification-banner-styles.js"
import { phoneFloatingStyles } from "./phone-floating-styles.js"
import PhoneSheetControls from "./phone-sheet-controls.js"
import { terminalOsStyles } from "./styles.js"

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const entry = (id: string) => ({
  key: `k1:${id}`,
  kernel: { id: "k1", name: "studio" },
  answerable: true,
  card: {
    kind: "needs_you", id, cardId: id, snoozedUntilMs: null, roomId: "kernel-access",
    origin: { kind: "chariox", label: "Chariox", appId: null, appName: null, agentId: null, agentName: null, roomTitle: null, itemTarget: null },
    interaction: { id, kind: "decision", cardType: "card_action", title: `Question ${id}`, message: "Yes or no?", askerName: "", requestedAtMs: 1_700_000_000_000, choices: [] },
  },
}) as unknown as InboxEntry

const quietKernels = new Set<KernelId>(), loadedKernels = new Set(["k1" as KernelId]), targets = {} as BannerTargets
const waiting = [{ entries: [], loadedKernels, doNotDisturb: false, quietKernels }]

/** The banners of a page on which each movement ends when the test says so; `moves: false` is a page without movement. */
async function banners(t: { after(run: () => unknown): void }, moves: boolean) {
  const ends: (() => void)[] = [], page = document.createElement("div"), root = createRoot(page), real = Object.getOwnPropertyDescriptor(window.HTMLElement.prototype, "getAnimations")
  document.body.append(page)
  Object.defineProperty(window.HTMLElement.prototype, "getAnimations", { configurable: true, value: () => moves ? [{ finished: new Promise<void>(done => { ends.push(done) }) }] : [] })
  t.after(async () => {
    await act(async () => root.unmount())
    page.remove()
    if (real) Object.defineProperty(window.HTMLElement.prototype, "getAnimations", real)
    else delete (window.HTMLElement.prototype as { getAnimations?: unknown }).getAnimations
  })
  return {
    show: (entries: readonly InboxEntry[], hidden = false) => act(async () => root.render(<NotificationBanners waiting={waiting} entries={entries} loadedKernels={loadedKernels} doNotDisturb={false} quietKernels={quietKernels} hidden={hidden} compact targets={targets} />)),
    close: () => act(async () => page.querySelector<HTMLElement>("[data-action='close-notification-banner']")!.click()),
    end: () => act(async () => { for (const end of ends.splice(0)) end() }),
    standing: () => [...page.querySelectorAll("[data-notification-banner] [data-banner-title]")].map(node => node.textContent),
    leaving: () => [...page.querySelectorAll<HTMLElement>(".notification-banner-layer[data-leaving]")],
  }
}

test("row 1912: a closed banner moves out without input or name, and is gone when its movement ends", async t => {
  const page = await banners(t, true)
  await page.show([entry("one")])
  assert.deepEqual(page.standing(), ["Question one"])
  await page.close()
  assert.deepEqual(page.standing(), [], "it is no banner any more")
  const [gone] = page.leaving()
  assert.equal(gone?.textContent?.includes("Question one"), true, "it leaves with what it said")
  assert.equal(gone?.inert && gone.getAttribute("aria-hidden"), "true")
  assert.equal(gone?.querySelector("[data-action]"), null, "nothing in it can be pressed")
  await page.end()
  assert.deepEqual(page.leaving(), [])
})

test("row 1912: the next banner does not wait for the one that leaves", async t => {
  const page = await banners(t, true)
  await page.show([entry("one"), entry("two")])
  const [first] = page.standing()
  await page.close()
  assert.equal(page.standing().length, 1)
  assert.notEqual(page.standing()[0], first)
  assert.equal(page.leaving().length, 1)
})

test("row 1912: the lock screen takes a banner away at once, also one that is leaving", async t => {
  const page = await banners(t, true)
  await page.show([entry("one")])
  await page.show([entry("one")], true)
  assert.deepEqual([page.standing().length, page.leaving().length], [0, 0])
  await page.show([entry("one")])
  await page.close()
  assert.equal(page.leaving().length, 1)
  await page.show([entry("one")], true)
  assert.equal(page.leaving().length, 0)
  await page.show([entry("two"), entry("three")])
  await page.close()
  await page.close()
  assert.equal(page.leaving().length, 2, "closed one right after the other, both are on their way")
  await page.show([entry("two"), entry("three")], true)
  assert.equal(page.leaving().length, 0, "neither stands still under the lock screen")
})

test("row 1912: where nothing moves, a closed banner is just gone", async t => {
  const page = await banners(t, false)
  await page.show([entry("one")])
  await page.close()
  assert.deepEqual([page.standing().length, page.leaving().length], [0, 0])
})

test("row 1912: the banner, a page's row, the page zoom and a floating window take the length battery saving shortens", () => {
  // Where the page has no shared length, each keeps the length it had: the banner 180 ms, the others the Desk's.
  const banner = "var(--move-duration, calc(var(--ms) * 180))", desk = "var(--move-duration, var(--desk-slide-duration))"
  for (const [name, css, rule] of [
    ["banner in", notificationBannerStyles, /animation: notification-banner-slide-in ([^;]*)/g],
    ["banner out", notificationBannerStyles, /animation: notification-banner-slide-out ([^;]*)/g],
    ["page row", phoneBrowserStyles, /\.phone-browser-page-row \{[^}]*?transition: ([^;]*)/g],
    ["page zoom", screenshotStyles, /\[data-page-zoom-moves\][^{]*\{ transition: ([^;]*)/g],
    ["floating window", phoneFloatingStyles, /\.phone-floating:not\(\[data-dragging\]\) \{\s*transition: ([^;]*)/g],
  ] as const) {
    const lengths = [...css.matchAll(rule)].map(found => found[1]!).filter(length => length !== "none")
    const shared = name.startsWith("banner") ? banner : desk
    assert.ok(lengths.length > 0, name)
    for (const length of lengths) {
      assert.ok(length.includes(shared), `${name}: ${length}`)
      assert.doesNotMatch(length.replaceAll(shared, ""), /duration|--ms/, name)
    }
  }
})

test("row 1912: a card's sheet that opens with the banner leaves the banner alone, it stands above the sheet", async t => {
  const page = document.createElement("div"), root = createRoot(page)
  document.body.append(page)
  t.after(async () => { await act(async () => root.unmount()); page.remove() })
  await act(async () => root.render(<div className="shell"><div className="desktop" /><div data-notification-banner-layer /><div className="shell-overlay"><section role="dialog" aria-modal="true"><PhoneSheetControls back={() => {}} /></section></div></div>))
  assert.equal(page.querySelector<HTMLElement>(".desktop")!.inert, true, "what the sheet covers takes no input")
  assert.notEqual(page.querySelector<HTMLElement>("[data-notification-banner-layer]")!.inert, true)
})

test("row 1912: what leaves takes no input and still moves", () => {
  const lines = terminalOsStyles.split("\n").filter(line => line.startsWith(".terminal-os :is(.desktop[data-desk-active") && line.includes('.shell[data-shell-locked="true"]'))
  assert.equal(lines.length, 4)
  assert.ok(lines.at(-1)!.includes("animation-play-state: paused !important"), "the rule that holds still what takes no input")
  for (const line of lines) assert.match(line, /, \[inert\]:not\(\.ap-leave, \[data-leaving\]\), /)
})
