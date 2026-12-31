// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3065: .phone-agent-presence and .device-talk-notice move into the top bar's own space
// (zero fixed-position floating pills over content, zero bar jump, strict priority order:
// Offline/Reconnecting > Talk notice > Acting agent, one line, never stacked).
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test, { type TestContext } from "node:test"
import { act } from "react"
import type { KernelEntry } from "@chariox/terminal-domain"
import { appears } from "./appears-test-support.js"
import { deviceTalkNoticeStyles } from "./device-talk-notice.js"
import { shellFontFaceSpecs } from "./fonts.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"
import { terminalOsStyles } from "./styles.js"
import { agentPresenceStyles } from "./ui-actions/agent-presence-styles.js"

const fontDataUrlByFile = new Map(
  shellFontFaceSpecs.map(spec => {
    const filePath = fileURLToPath(new URL(`../../src/assets/fonts/${spec.file}`, import.meta.url))
    return [spec.file, `data:${spec.mime};base64,${readFileSync(filePath).toString("base64")}`]
  }),
)

function inlineShellFonts(css: string): string {
  return css.replace(/url\("\/assets\/fonts\/([^"]+)"\)/g, (match, file: string) => {
    const dataUrl = fontDataUrlByFile.get(file)
    return dataUrl ? `url("${dataUrl}")` : match
  })
}

const inlinedTerminalOsStyles = inlineShellFonts(terminalOsStyles)
const requireBrowser = process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true"
const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

async function chrome(t: TestContext) {
  if (!chromePath) {
    if (requireBrowser) assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    t.skip("no Chrome binary found")
    return null
  }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  return browser
}

function captureHtml(doc: Document): string {
  const extraStyles = [...doc.head.querySelectorAll("style")].map(style => inlineShellFonts(style.outerHTML)).join("")
  return `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width, initial-scale=1"><style>${inlinedTerminalOsStyles}</style><style>${phoneShellStyles}</style><style>${agentPresenceStyles}</style><style>${deviceTalkNoticeStyles}</style>${extraStyles}</head>${doc.body.outerHTML}</html>`
}

async function mountPhoneWithSurface(t: TestContext, options: { readonly openRoom?: boolean; readonly deviceOnline?: boolean } = {}) {
  let now = Date.now()
  const timers = new Map<() => void, number>()
  const entries: KernelEntry[] = [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Studio", issuer: "cloud", presence: "online" }]
  const kernel = new FakeKernel(id("k1"))
  kernel.renamedTo = "Quarterly Architecture Planning"
  let surfaceId: string | null = null
  const unlockedLock = {
    pin_configured: true,
    pin_length: 4,
    locked: false,
    chariox_locked: false,
    shell_locked: false,
    screen_blanked: false,
    failed_attempts: 0,
    enforced_for_client: true,
  }
  const origSend = kernel.send.bind(kernel)
  kernel.send = async function<T>(request: Parameters<typeof origSend>[0]): Promise<T> {
    if ("RegisterUiSurface" in request) {
      surfaceId = "uis-k1"
      return { UiSurfaceRegistered: { surface_id: surfaceId } } as T
    }
    if ("AnswerUiAction" in request) return {} as T
    if ("Device" in request && (request.Device as { command?: { op?: string } })?.command?.op === "lock") {
      return { Device: { result: { op: "lock", lock: unlockedLock } } } as T
    }
    return origSend<T>(request)
  }

  let online = options.deviceOnline ?? true
  const origOnLine = Object.getOwnPropertyDescriptor(globalThis.navigator, "onLine")
  Object.defineProperty(globalThis.navigator, "onLine", { configurable: true, get: () => online })
  t.after(() => { if (origOnLine) Object.defineProperty(globalThis.navigator, "onLine", origOnLine); else delete (globalThis.navigator as { onLine?: boolean }).onLine })

  const shell = await mount(t, {
    compact: true,
    entries,
    kernels: [kernel],
    localKernelId: id("k1"),
    url: "http://127.0.0.1:44123/terminal?local_ui=1",
    now: () => now,
    schedule: (callback, delay) => {
      if (delay === 1_000) { timers.set(callback, delay); return () => { timers.delete(callback) } }
      const handle = setTimeout(callback, delay)
      return () => clearTimeout(handle)
    },
  })
  const tick = (ms: number) => act(async () => {
    now += ms
    const statusTimer = [...timers].find(([, delay]) => delay === 1_000)?.[0]
    statusTimer?.()
  })

  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1200 }) })
  await kernel.pushResources()
  if (options.openRoom) {
    await shell.openRoom()
    await appears(() => shell.doc.querySelector(".phone-controls [data-machine-chip]"), "room top bar mounts")
  } else {
    await appears(() => shell.doc.querySelector(".phone-bar [data-machine-chip]"), "desk top bar mounts")
  }

  const startAgentPresence = async (
    name = "Ada",
    options: { readonly agentId?: string; readonly callId?: string; readonly action?: string; readonly input?: Record<string, unknown> } = {},
  ) => {
    const { surfaceId: idRegistered } = await appears(() => (surfaceId ? { surfaceId } : null), "ui surface registered")
    await act(async () => {
      kernel.emit({
        event: "ui_action_requested",
        surface_id: idRegistered,
        call_id: options.callId ?? `call-${name}`,
        agent: { id: options.agentId ?? `agent-${name}`, name, colour: "violet" },
        action: options.action ?? "window.list",
        input: options.input ?? {},
        deadline_ms: 20_000,
      } as never)
    })
  }

  const emitTalkNotice = async (answer: string | null) => {
    const lock = {
      ...unlockedLock,
      talk_while_locked: false,
      ...(answer ? { talk: { state: "failed", words: "", answer } } : {}),
    }
    await act(async () => {
      kernel.emit({
        event: "kernel_resource_changed",
        resource: "device_area",
        params: { area: "lock" },
        revision: JSON.stringify(lock),
        body: { snapshot: { data: { result: { op: "lock", lock } } } },
      } as never)
    })
  }

  const goOffline = async () => {
    online = false
    await act(async () => { kernel.setStatus({ state: "reconnecting", reason: "connection lost" }) })
    await act(async () => { kernel.setStatus({ state: "reconnecting", reason: "disconnected", attemptFailed: true }) })
    await tick(5_001)
    await tick(70_000)
    await act(async () => { kernel.setStatus({ state: "reconnecting", reason: "retry failed", attemptFailed: true }) })
  }

  return { shell, kernel, startAgentPresence, emitTalkNotice, goOffline }
}

test("row 3065: fixed-position rules for .phone-agent-presence and .device-talk-notice are removed completely", () => {
  assert.doesNotMatch(agentPresenceStyles, /\.phone-agent-presence\b/, "no fixed .phone-agent-presence overlay rule")
  assert.doesNotMatch(deviceTalkNoticeStyles, /position:\s*fixed/, "no fixed .device-talk-notice floating overlay rule")
})

test("row 3065: phone top bar enforces priority order (Offline > Talk notice > Agent presence), one line, never stacked, on Desktop and in a Room", async t => {
  for (const openRoom of [false, true]) {
    const { shell, startAgentPresence, emitTalkNotice, goOffline } = await mountPhoneWithSurface(t, { openRoom })
    const barSelector = openRoom ? ".phone-controls" : ".phone-bar"

    // 1. Agent presence alone -> rendered inside the top bar, never as floating .phone-agent-presence.
    await startAgentPresence("Ada")
    await appears(() => shell.doc.querySelector(".ui-agent-pill"), `openRoom=${openRoom}: presence pill mounts`)
    assert.ok(shell.doc.querySelector(`${barSelector} .ui-agent-pill`), `openRoom=${openRoom}: presence pill lives inside top bar`)
    assert.ok(!shell.doc.querySelector(".phone-agent-presence"), `openRoom=${openRoom}: no floating .phone-agent-presence wrapper`)
    assert.equal(shell.doc.querySelector(barSelector)?.getAttribute("data-phone-top-notice"), "presence")
    assert.match(shell.doc.querySelector(`${barSelector} .ui-agent-pill`)?.textContent ?? "", /Ada is using your screen/)

    // 2. Talk notice arrives while agent presence is active -> Talk notice wins (Priority 2 > Priority 3), never stacked.
    await emitTalkNotice("Finish the call to talk.")
    await appears(() => shell.doc.querySelector("[data-device-talk-notice]"), `openRoom=${openRoom}: talk notice mounts`)
    assert.ok(shell.doc.querySelector(`${barSelector} [data-device-talk-notice]`), `openRoom=${openRoom}: talk notice lives inside top bar`)
    assert.equal(shell.doc.querySelector(barSelector)?.getAttribute("data-phone-top-notice"), "talk")
    assert.equal(shell.doc.querySelector(`${barSelector} [data-device-talk-notice]`)?.textContent, "Finish the call to talk.")
    assert.ok(!shell.doc.querySelector(`${barSelector} .ui-agent-pill`), `openRoom=${openRoom}: presence pill yields to talk notice (never stacked)`)

    // 3. Offline arrives while BOTH talk notice and agent presence are active -> Offline wins (Priority 1 > 2 > 3).
    await goOffline()
    const offlineChip = await appears(
      () => shell.doc.querySelector<HTMLElement>(`${barSelector} [data-machine-chip][data-connectivity-state='offline']`),
      `openRoom=${openRoom}: Offline wins priority over talk notice and agent presence`,
    )
    assert.equal(offlineChip.textContent, "Offline")
    assert.equal(shell.doc.querySelector(barSelector)?.getAttribute("data-phone-top-notice"), null, `openRoom=${openRoom}: top-bar notice clears so Offline stays visible`)
    assert.ok(!shell.doc.querySelector(`${barSelector} [data-device-talk-notice]`), `openRoom=${openRoom}: talk notice does not stack over Offline`)
    assert.ok(!shell.doc.querySelector(`${barSelector} .ui-agent-pill`), `openRoom=${openRoom}: agent presence does not stack over Offline`)

    // Clearing talk notice restores cleanly; never leaves stale overlays.
    await emitTalkNotice(null)
    assert.ok(!shell.doc.querySelector("[data-device-talk-notice]"))
    await shell.dispose()
  }
})

test("row 3065 (real Chrome 390px and 320px): presence and talk notices stay inside the 44px top bar with zero bar jump and zero overlap with Desktop icons or Room content", async t => {
  const browser = await chrome(t)
  if (!browser) return

  for (const openRoom of [false, true]) {
    const { shell, startAgentPresence, emitTalkNotice } = await mountPhoneWithSurface(t, { openRoom })
    const baselineHtml = captureHtml(shell.doc)
    await startAgentPresence("Ada")
    await appears(() => shell.doc.querySelector(".ui-agent-pill"), "presence mounts")
    const presenceHtml = captureHtml(shell.doc)
    await emitTalkNotice("Finish the call to talk.")
    await appears(() => shell.doc.querySelector("[data-device-talk-notice]"), "talk notice mounts")
    const talkHtml = captureHtml(shell.doc)
    await shell.dispose()

    for (const width of [390, 320]) {
      const measure = async (html: string): Promise<{
        readonly barHeight: number
        readonly barTop: number
        readonly barBottom: number
        readonly noticeTop: number | null
        readonly noticeBottom: number | null
        readonly noticeRight: number | null
        readonly noticeHeight: number | null
        readonly noticeWeight: string | null
        readonly refWeight: string | null
        readonly moreRight: number | null
        readonly moreWidth: number | null
        readonly firstTileTop: number | null
      }> => {
        const page = await browser.newPage({ viewport: { width, height: 844 } })
        try {
          await page.setContent(html)
          await page.evaluate(() => document.fonts.ready)
          return await page.evaluate(() => {
            const bar = (document.querySelector(".phone-bar") ?? document.querySelector(".phone-controls"))!
            const isRoom = bar.classList.contains("phone-controls")
            const notice = bar.querySelector<HTMLElement>(".phone-top-notice")
            const noticeText = notice?.querySelector<HTMLElement>(".ui-agent-names, .device-talk-notice")
            const refText = isRoom
              ? bar.querySelector<HTMLElement>(".phone-window-title strong")
              : bar.querySelector<HTMLElement>("[data-action='desk-overview'] span")
            const more = bar.querySelector<HTMLElement>(".phone-more-trigger, [data-phone-local='desk-more']")
            const tile = document.querySelector<HTMLElement>(".desktop-home .desktop-tile")
            const barRect = bar.getBoundingClientRect()
            const noticeRect = notice?.getBoundingClientRect() ?? null
            const moreRect = more?.getBoundingClientRect() ?? null
            const tileRect = tile?.getBoundingClientRect() ?? null
            return {
              barHeight: barRect.height,
              barTop: barRect.top,
              barBottom: barRect.bottom,
              noticeTop: noticeRect?.top ?? null,
              noticeBottom: noticeRect?.bottom ?? null,
              noticeRight: noticeRect?.right ?? null,
              noticeHeight: noticeRect?.height ?? null,
              noticeWeight: noticeText ? getComputedStyle(noticeText).fontWeight : null,
              refWeight: refText ? getComputedStyle(refText).fontWeight : null,
              moreRight: moreRect?.right ?? null,
              moreWidth: moreRect?.width ?? null,
              firstTileTop: tileRect?.top ?? null,
            }
          })
        } finally {
          await page.close()
        }
      }

      const base = await measure(baselineHtml)
      for (const [label, html] of [["presence", presenceHtml], ["talk", talkHtml]] as const) {
        const m = await measure(html)
        assert.equal(m.barHeight, base.barHeight, `openRoom=${openRoom} ${width}px ${label}: top bar height must not jump`)
        assert.equal(m.barTop, base.barTop, `openRoom=${openRoom} ${width}px ${label}: top bar top must not jump`)
        assert.ok(m.noticeTop !== null && m.noticeBottom !== null, `openRoom=${openRoom} ${width}px ${label}: notice is rendered inside the bar`)
        assert.ok(m.noticeTop >= m.barTop - 1 && m.noticeBottom <= m.barBottom + 1, `openRoom=${openRoom} ${width}px ${label}: notice stays strictly inside bar bounds (${m.noticeTop}..${m.noticeBottom} vs ${m.barTop}..${m.barBottom})`)
        assert.ok(m.noticeRight !== null && m.noticeRight <= width, `openRoom=${openRoom} ${width}px ${label}: notice fits within ${width}px`)
        assert.equal(m.noticeWeight, base.refWeight, `openRoom=${openRoom} ${width}px ${label}: notice font-weight (${m.noticeWeight}) matches bar label weight (${base.refWeight})`)
        assert.ok(m.moreWidth !== null && m.moreWidth >= 44 && m.moreRight !== null && m.moreRight <= width, `openRoom=${openRoom} ${width}px ${label}: right More button stays visible and 44px wide (${m.moreWidth}, right=${m.moreRight})`)
        assert.ok(m.noticeRight !== null && m.moreRight !== null && m.noticeRight <= m.moreRight - m.moreWidth, `openRoom=${openRoom} ${width}px ${label}: notice never overlaps right More button`)
        if (!openRoom && m.firstTileTop !== null) {
          assert.ok(m.noticeBottom <= m.firstTileTop, `Desktop ${width}px ${label}: notice (${m.noticeBottom}) must not overlap first icon row (${m.firstTileTop})`)
        }
      }
    }
  }
})

test("row 3065: Desktop keeps window-switcher and More visible/tappable at the same place, tapping the notice triggers the covered title action (Desk and Room), and long agent names cut only the name", async t => {
  const browser = await chrome(t)
  if (!browser) return

  // 1. Desktop: tap notice -> opens Desks overview; window-switcher stays visible & tappable at same position.
  const desk = await mountPhoneWithSurface(t, { openRoom: false })
  const deskBaseHtml = captureHtml(desk.shell.doc)
  await desk.startAgentPresence("Senior Architecture Review Assistant")
  await appears(() => desk.shell.doc.querySelector(".phone-bar .ui-agent-pill"), "long-name presence mounts on Desktop")
  const deskLongHtml = captureHtml(desk.shell.doc)

  const deskSwitcher = desk.shell.doc.querySelector<HTMLButtonElement>(".phone-bar [data-action='window-switcher']")!
  const deskMore = desk.shell.doc.querySelector<HTMLButtonElement>(".phone-bar [data-phone-local='desk-more']")!
  const deskNoticeBtn = desk.shell.doc.querySelector<HTMLButtonElement>(".phone-bar button.phone-top-notice")
  assert.ok(deskNoticeBtn, "Desktop notice is a tappable button (no dead tap)")
  assert.ok(deskSwitcher && deskMore, "Desktop window-switcher and More remain mounted")

  // Tapping the Desktop notice opens Desks overview (same as tapping Desk 1).
  await act(async () => { deskNoticeBtn.click() })
  await appears(() => desk.shell.doc.querySelector("[aria-label='Desks'], .desk-overview"), "tapping Desktop notice opens Desks overview")
  await desk.shell.dispose()

  // 2. Room: tap notice -> opens All windows and Desk (same as tapping window title).
  const room = await mountPhoneWithSurface(t, { openRoom: true })
  await room.startAgentPresence("Ada")
  await appears(() => room.shell.doc.querySelector(".phone-controls .ui-agent-pill"), "presence mounts in Room")
  const roomNoticeBtn = room.shell.doc.querySelector<HTMLButtonElement>(".phone-controls button.phone-top-notice")
  assert.ok(roomNoticeBtn, "Room notice is a tappable button (no dead tap)")
  await act(async () => { roomNoticeBtn.click() })
  await appears(() => room.shell.doc.querySelector(".phone-switcher"), "tapping Room notice opens window switcher")
  await room.shell.dispose()

  // 3. Real Chrome 390px and 320px: cascade + More stay visible at identical coordinates,
  //    long name cuts ONLY in .ui-agent-names, NEVER in .ui-agent-verb (" is using your screen").
  for (const width of [390, 320]) {
    const measureDesk = async (html: string): Promise<{
      readonly switcherLeft: number
      readonly switcherRight: number
      readonly switcherVisible: boolean
      readonly moreLeft: number
      readonly moreRight: number
      readonly noticeRight: number | null
      readonly verbText: string | null
      readonly verbClipped: boolean | null
      readonly namesClipped: boolean | null
    }> => {
      const page = await browser.newPage({ viewport: { width, height: 844 } })
      try {
        await page.setContent(html)
        await page.evaluate(() => document.fonts.ready)
        return await page.evaluate(() => {
          const bar = document.querySelector<HTMLElement>(".phone-bar")!
          const switcher = bar.querySelector<HTMLElement>("[data-action='window-switcher']")!
          const more = bar.querySelector<HTMLElement>("[data-phone-local='desk-more']")!
          const notice = bar.querySelector<HTMLElement>(".phone-top-notice")
          const names = notice?.querySelector<HTMLElement>(".ui-agent-names")
          const verb = notice?.querySelector<HTMLElement>(".ui-agent-verb")
          const swRect = switcher.getBoundingClientRect()
          const moreRect = more.getBoundingClientRect()
          const noticeRect = notice?.getBoundingClientRect() ?? null
          return {
            switcherLeft: swRect.left,
            switcherRight: swRect.right,
            switcherVisible: getComputedStyle(switcher).visibility === "visible",
            moreLeft: moreRect.left,
            moreRight: moreRect.right,
            noticeRight: noticeRect?.right ?? null,
            verbText: verb?.textContent ?? null,
            verbClipped: verb ? verb.scrollWidth > verb.clientWidth + 1 : null,
            namesClipped: names ? names.scrollWidth > names.clientWidth + 1 : null,
          }
        })
      } finally {
        await page.close()
      }
    }

    const base = await measureDesk(deskBaseHtml)
    const active = await measureDesk(deskLongHtml)
    assert.equal(active.switcherVisible, true, `${width}px: window-switcher stays visible during notice`)
    assert.equal(active.switcherLeft, base.switcherLeft, `${width}px: window-switcher does not move`)
    assert.equal(active.moreLeft, base.moreLeft, `${width}px: More button does not move`)
    assert.ok(active.noticeRight !== null && active.noticeRight <= active.switcherLeft, `${width}px: notice (${active.noticeRight}) never covers window-switcher (${active.switcherLeft})`)
    assert.equal(active.verbText, " is using your screen", `${width}px: verb span holds ' is using your screen'`)
    assert.equal(active.verbClipped, false, `${width}px: 'is using your screen' is never cut`)
    assert.equal(active.namesClipped, true, `${width}px: long agent name ellipsizes inside the name span`)
  }
})

test("row 3065: agent presence notice disappears at once on cancel, agent stop, or machine going away (zero 3s linger)", async t => {
  // 1. Cancelled in-flight action clears presence synchronously with no 3s linger.
  {
    const { shell, kernel, startAgentPresence } = await mountPhoneWithSurface(t, { openRoom: false })
    await startAgentPresence("Ada", { callId: "call-cancel-check", action: "ui.highlight", input: { control: "phone:switcher" } })
    await appears(() => shell.doc.querySelector(".phone-bar .ui-agent-pill"), "presence mounts before cancel")
    await act(async () => {
      kernel.emit({ event: "ui_action_cancelled", surface_id: "uis-k1", call_id: "call-cancel-check" } as never)
    })
    assert.ok(!shell.doc.querySelector(".phone-bar .ui-agent-pill"), "cancelled action clears agent presence at once without 3s linger")
    await shell.dispose()
  }

  // 2. Machine going away (disconnect/reconnecting) clears presence at once even during linger.
  {
    const { shell, kernel, startAgentPresence } = await mountPhoneWithSurface(t, { openRoom: false })
    await startAgentPresence("Ada")
    await appears(() => shell.doc.querySelector(".phone-bar .ui-agent-pill"), "presence mounts before disconnect")
    await act(async () => {
      kernel.setStatus({ state: "reconnecting", reason: "connection lost" })
    })
    assert.ok(!shell.doc.querySelector(".phone-bar .ui-agent-pill"), "machine going away clears agent presence at once")
    await shell.dispose()
  }

  // 3. Agent stopping (status leaves working) clears lingering presence at once.
  {
    const { shell, kernel, startAgentPresence } = await mountPhoneWithSurface(t, { openRoom: false })
    const assistantBase = {
      assistant_id: "asst-ada",
      name: "Ada",
      provider: "codex",
      is_default: true,
      thread: { session_id: "room-asst-ada", agent_id: "agent-asst-ada" },
      created_at_ms: 1,
    }
    await act(async () => {
      kernel.emit({
        event: "room_list_rows_changed",
        inventory_version: "v-asst-working",
        assistants: [{ ...assistantBase, activity: "working" }],
      } as never)
    })
    await startAgentPresence("Ada", { agentId: "agent-asst-ada", callId: "call-stop-check", action: "ui.point", input: { x: 100, y: 100 } })
    await appears(() => shell.doc.querySelector(".phone-bar .ui-agent-pill"), "presence mounts while agent working")
    // ui.point finishes synchronously and enters the 3s linger window; stopping the agent must clear presence at once (0 ms).
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })
    assert.ok(shell.doc.querySelector(".phone-bar .ui-agent-pill"), "presence still lingers while agent is working")
    await act(async () => {
      kernel.emit({
        event: "room_list_rows_changed",
        inventory_version: "v-asst-idle",
        assistants: [{ ...assistantBase, activity: "idle" }],
      } as never)
    })
    assert.ok(!shell.doc.querySelector(".phone-bar .ui-agent-pill"), "agent stopping clears lingering presence at once without waiting for 3s linger")
    await shell.dispose()
  }
})
