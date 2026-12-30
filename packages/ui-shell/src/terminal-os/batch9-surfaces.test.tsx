// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 9 (#61-#63): quiet Agents Panel loading, shared overview backdrop, PhoneFiles delayed loading mark, and phone call banner/SIM 44px touch targets.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { cleanup, render } from "@testing-library/react"
import { createDataStore, isAssistantsLoading, phoneStatusResource, type CallSnapshot, type KernelConnectivity, type KernelId, type KernelsState, type Navigator, type OutlineKernel, type PhoneStatus } from "@chariox/terminal-domain"
import { stylesheet } from "../styles.js"
import { terminalOsStyles } from "./styles.js"
import { phoneTypeStyles } from "./phone-type-styles.js"
import { DataProvider } from "./data/data-context.js"
import { AssistantsMenuSection } from "./agents-panel/agents-panel-parts.js"
import { overviewStyles } from "./overview-styles.js"
import { workflowStyles } from "./workflows/workflow-styles.js"
import { CompactPersonCallBanner, personCallBannerStyles } from "./programs/phone/person-call-banner.js"
import { incomingCallStyles } from "./programs/phone/incoming-call-surface.js"
import { PhoneFiles } from "./programs/files/phone-files.js"
import { SimUnlockSheet, simUnlockStyles } from "./sim-unlock-sheet.js"

test.afterEach(cleanup)

function kernelsWith(entries: readonly (readonly [string, KernelConnectivity])[]): KernelsState {
  const order = entries.map(([id]) => id as KernelId)
  const byId = Object.fromEntries(entries.map(([id, connectivity]) => [id, { id, name: id, connectivity }]))
  return { order, byId } as unknown as KernelsState
}

test("isAssistantsLoading waits only for machines that can answer and excludes needs-update and reconnecting", () => {
  const connected = kernelsWith([["k1", { state: "connected", protocol: 1051 }]])
  assert.equal(isAssistantsLoading(connected, {}, 0), true, "unanswered connected machine is loading")
  assert.equal(isAssistantsLoading(connected, { k1: [] }, 0), false, "answered connected machine stops loading")
  assert.equal(isAssistantsLoading(connected, {}, 1), false, "non-empty rows never report loading")

  assert.equal(isAssistantsLoading(kernelsWith([["k1", { state: "connecting" }]]), {}, 0), true)
  assert.equal(isAssistantsLoading(kernelsWith([["k1", { state: "unknown" }]]), {}, 0), true)

  for (const state of [
    { state: "needs-update", protocol: 1000 },
    { state: "reconnecting", reason: "dropped" },
    { state: "offline" },
    { state: "unreachable", reason: "timeout" },
    { state: "access-expired", issuer: "cloud" },
  ] as const satisfies readonly KernelConnectivity[]) {
    assert.equal(
      isAssistantsLoading(kernelsWith([["k1", state]]), {}, 0),
      false,
      `connectivity state ${state.state} must not keep Assistants loading forever`,
    )
  }

  const loading = isAssistantsLoading(connected, {}, 0)
  const { container, rerender } = render(
    <AssistantsMenuSection
      rows={[]}
      totalCount={loading ? null : 0}
      machineLabel="All"
      machineFiltered={false}
      machineMenuOpen={false}
      selectedKey={null}
      emptyText={loading ? null : "No assistants yet."}
    />,
  )
  assert.equal(container.querySelector(".agents-section-title small"), null)
  assert.equal(container.querySelector("[data-assistants-empty]"), null)
  assert.doesNotMatch(container.textContent ?? "", /No assistants yet|Assistants\s*0/)

  const settled = isAssistantsLoading(kernelsWith([["k1", { state: "needs-update", protocol: 1000 }]]), {}, 0)
  rerender(
    <AssistantsMenuSection
      rows={[]}
      totalCount={settled ? null : 0}
      machineLabel="All"
      machineFiltered={false}
      machineMenuOpen={false}
      selectedKey={null}
      emptyText={settled ? null : "No assistants yet."}
    />,
  )
  assert.equal(container.querySelector(".agents-section-title small")?.textContent, "0")
  assert.equal(container.querySelector("[data-assistants-empty]")?.textContent, "No assistants yet.")
})

test("Rooms and Workflows overviews inherit --sheet-shade without a diverging chrome backdrop override", () => {
  assert.doesNotMatch(overviewStyles, /\.service-window-overview\s*\{[^}]*background:/)
  assert.doesNotMatch(workflowStyles, /\.service-window-overview\s*\{[^}]*background:/)
  assert.match(overviewStyles, /\.window-list-overlay\s*\{[^}]*background:\s*var\(--sheet-shade\)/)
})

test("Batch 9 #61: PhoneFiles stays quiet before loaderDelayMs during initial folder load", () => {
  const { container } = render(
    <PhoneFiles
      folder="/work"
      active={null}
      read={{ listing: null, loading: true, refusal: null } as never}
      context={{ selected: new Set(), cut: new Set(), pick: () => {}, open: () => {}, menu: () => {}, drag: { dragging: new Set(), over: null, start: () => {}, end: () => {}, hint: null, target: () => ({ onDragOver: () => {}, onDragLeave: () => {}, onDrop: () => {} }) } }}
      viewer={null}
      restore={() => {}}
    />,
  )
  assert.equal(container.querySelector(".loading-mark"), null)
})

test("Batch 9 #62: CompactPersonCallBanner phone 44px controls override base compact rules in cascade order", () => {
  const baseActionsIndex = personCallBannerStyles.indexOf(".terminal-os .person-call-banner-actions > button {")
  const baseCollapseIndex = personCallBannerStyles.indexOf(".terminal-os .person-call-banner-collapse {")
  assert.ok(baseActionsIndex >= 0, "base action button rule exists")
  assert.ok(baseCollapseIndex >= 0, "base collapse button rule exists")
  const afterBase = personCallBannerStyles.slice(Math.max(baseActionsIndex, baseCollapseIndex))
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.terminal-os\s+\.person-call-banner-actions\s*>\s*button,\s*\.terminal-os\s+\.person-call-banner-actions\s*>\s*button\.button-danger\.button-danger\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.terminal-os\s+\.person-call-banner-collapse\s*\{[^}]*height:\s*auto;\s*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    incomingCallStyles,
    /\.incoming-call-screen\s+\.call-phone-prompt\s+\.call-prompt-input\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
  )
})

test("Batch 9 #63: SimUnlockSheet gives phone SIM PIN input and visibility toggle 44px touch targets", () => {
  const baseInputIndex = simUnlockStyles.indexOf(".sim-unlock-sheet .ui-input {")
  assert.ok(baseInputIndex >= 0, "base SIM input rule exists")
  const afterBase = simUnlockStyles.slice(baseInputIndex)
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.sim-unlock-sheet\s+\.ui-input\.ui-input\.ui-input\s*\{[^}]*min-height:\s*var\(--touch-target\);/,
  )
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.sim-unlock-sheet\s+\.device-secret-field-row\s*>\s*button[^{]*\{[^}]*min-height:\s*var\(--touch-target\);\s*min-width:\s*var\(--touch-target\);/,
  )
})

test("Batch 9 #62/#63 real browser (390px & 360px, light & dark): call banner >= 44px on one line with number or long name, all red & main buttons >= 44px on phone (28px wide), SIM PIN controls >= 44px", async t => {
  const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome-stable", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))
  if (!chromePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") {
      assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    }
    return
  }

  const store = createDataStore({ principal: "test-user", persistence: null })
  t.after(() => { store.close() })
  const kernel = {
    id: "k-phone" as KernelId,
    name: "phone-1",
    connectivity: { state: "connected", protocol: 1051 },
    projects: [],
    rooms: [],
  } as unknown as OutlineKernel
  const nav = { openViewLink: () => ({ close: async () => {} }) } as unknown as Pick<Navigator, "openViewLink">
  const initialCall: CallSnapshot = {
    call_id: "c-4989",
    direction: "incoming",
    state: "active",
    number: "+15550199",
    contact_name: null,
    started_at_ms: 1_000,
    answered_at_ms: 1_000,
    muted: false,
    speaker: false,
    handler: { kind: "person" },
  } as unknown as CallSnapshot
  const longNameCall: CallSnapshot = {
    ...initialCall,
    call_id: "c-4989-long",
    contact_name: "Alexandria Montgomery-Fitzwilliam",
  } as unknown as CallSnapshot
  store.put(phoneStatusResource, kernel.id, undefined, {
    voice_capable: true,
    open_calls: [initialCall, longNameCall],
    missed_count: 0,
    call_agent: { provider: "codex", model: "gpt-5", availability: { state: "ready" } },
  } as unknown as PhoneStatus)

  const compactRender = render(
    <DataProvider store={store}>
      <CompactPersonCallBanner navigator={nav} kernel={kernel} callId="c-4989" initialCall={initialCall} nowMs={43_000} expanded={false} />
    </DataProvider>,
  )
  const compactBannerHtml = compactRender.container.innerHTML
  compactRender.unmount()

  const longNameRender = render(
    <DataProvider store={store}>
      <CompactPersonCallBanner navigator={nav} kernel={kernel} callId="c-4989-long" initialCall={longNameCall} nowMs={43_000} expanded={false} />
    </DataProvider>,
  )
  const longNameBannerHtml = longNameRender.container.innerHTML
  longNameRender.unmount()

  const expandedRender = render(
    <DataProvider store={store}>
      <CompactPersonCallBanner navigator={nav} kernel={kernel} callId="c-4989" initialCall={initialCall} nowMs={43_000} expanded={true} />
    </DataProvider>,
  )
  const expandedBannerHtml = expandedRender.container.innerHTML
  expandedRender.unmount()

  const simRender = render(
    <SimUnlockSheet
      sim={{ state: "pin_required", retries_left: 3 }}
      busy={false}
      dismissLabel="Later"
      onUnlockPin={async () => ({ ok: true })}
      onUnlockPuk={async () => ({ ok: true })}
      onClose={() => {}}
    />,
  )
  const simSheetHtml = simRender.baseElement.querySelector(".sim-unlock-popup")?.outerHTML ?? ""
  simRender.unmount()
  assert.ok(simSheetHtml.includes("data-sim-pin-input"), "SimUnlockSheet rendered its popup markup")

  const allCss = [stylesheet, terminalOsStyles, phoneTypeStyles, personCallBannerStyles, simUnlockStyles, incomingCallStyles].join("\n")
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  try {
    for (const [theme, look] of [["light", "original"], ["dark", "catppuccin-mocha"]] as const) {
      for (const width of [390, 360] as const) {
        const page = await browser.newPage({ viewport: { width, height: 844 }, isMobile: true, hasTouch: true, colorScheme: theme })
        await page.setContent(`<!doctype html><html data-theme="${theme}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>${allCss}</style></head><body style="margin:0"><div class="terminal-os" data-look="${look}" data-density="comfortable"><div class="shell variant-a" data-has-call-dock="true"><div class="person-call-dock-layer">${compactBannerHtml}${longNameBannerHtml}${expandedBannerHtml}</div><div style="position:fixed;bottom:16px;left:16px;display:flex;gap:8px;"><button type="button" class="button-danger" data-solid="true" data-standalone-danger="true">Delete</button><button type="button" class="button-danger button-compact" data-standalone-danger-compact="true">Remove</button><button type="button" class="button-inverted" data-standalone-primary="true">Save</button><button type="button" class="button-inverted button-compact" data-standalone-primary-compact="true">Apply</button></div></div></div></body></html>`)
        const banner = await page.evaluate(() => {
          const rect = (sel: string) => {
            const el = document.querySelector<HTMLElement>(sel)
            if (!el) return null
            const r = el.getBoundingClientRect()
            return { left: Math.round(r.left), top: Math.round(r.top), right: Math.round(r.right), width: Math.round(r.width), height: Math.round(r.height) }
          }
          const measureBanner = (id: string) => ({
            mute: rect(`[data-person-call-banner="${id}"] [data-action="phone-mute"]`),
            speaker: rect(`[data-person-call-banner="${id}"] [data-action="phone-speaker"]`),
            handOver: rect(`[data-person-call-banner="${id}"] [data-action="phone-hand-to-agent"]`),
            hangup: rect(`[data-person-call-banner="${id}"] [data-action="phone-hangup"]`),
            head: rect(`[data-person-call-banner="${id}"] .person-call-banner-head`),
          })
          return {
            scrollWidth: document.documentElement.scrollWidth,
            num: measureBanner("c-4989"),
            longName: measureBanner("c-4989-long"),
            collapse: rect('[data-call-banner-mode="expanded"] [data-action="collapse-call-banner"]'),
            standaloneDanger: rect('[data-standalone-danger="true"]'),
            standaloneDangerCompact: rect('[data-standalone-danger-compact="true"]'),
            standalonePrimary: rect('[data-standalone-primary="true"]'),
            standalonePrimaryCompact: rect('[data-standalone-primary-compact="true"]'),
          }
        })
        assert.ok(banner.scrollWidth <= width, `${theme}@${width}: no horizontal overflow (scrollWidth=${banner.scrollWidth})`)
        for (const [kind, b] of [["number", banner.num], ["longName", banner.longName]] as const) {
          assert.ok(b.mute && b.mute.height >= 44, `${theme}@${width} ${kind}: Mute >= 44px (got ${b.mute?.height})`)
          assert.ok(b.speaker && b.speaker.height >= 44, `${theme}@${width} ${kind}: Speaker >= 44px (got ${b.speaker?.height})`)
          assert.ok(b.handOver && b.handOver.height >= 44, `${theme}@${width} ${kind}: Let agent take over >= 44px (got ${b.handOver?.height})`)
          assert.ok(b.hangup && b.hangup.height >= 44, `${theme}@${width} ${kind}: red Hang up >= 44px (got ${b.hangup?.height})`)
          for (const [name, box] of [["speaker", b.speaker], ["handOver", b.handOver], ["hangup", b.hangup]] as const) {
            assert.ok(Math.abs(box.top - b.mute.top) <= 2, `${theme}@${width} ${kind}: ${name} top (${box.top}) aligns on one line with Mute (${b.mute.top})`)
          }
          assert.ok(b.hangup.right <= width, `${theme}@${width} ${kind}: Hang up fits inside ${width}px viewport (right=${b.hangup.right})`)
          assert.ok(b.head && b.head.right <= width, `${theme}@${width} ${kind}: caller head fits inside ${width}px viewport (right=${b.head?.right})`)
        }
        assert.ok(banner.collapse && banner.collapse.height >= 44, `${theme}@${width}: Collapse >= 44px (got ${banner.collapse?.height})`)
        assert.ok(banner.standaloneDanger && banner.standaloneDanger.height >= 44, `${theme}@${width}: red .button-danger >= 44px on phone (got ${banner.standaloneDanger?.height})`)
        assert.ok(banner.standaloneDangerCompact && banner.standaloneDangerCompact.height >= 44, `${theme}@${width}: compact .button-danger >= 44px on phone (got ${banner.standaloneDangerCompact?.height})`)
        assert.ok(banner.standalonePrimary && banner.standalonePrimary.height >= 44, `${theme}@${width}: main .button-inverted >= 44px on phone (got ${banner.standalonePrimary?.height})`)
        assert.ok(banner.standalonePrimaryCompact && banner.standalonePrimaryCompact.height >= 44, `${theme}@${width}: compact .button-inverted >= 44px on phone (got ${banner.standalonePrimaryCompact?.height})`)

        if (width === 390) {
          await page.setContent(`<!doctype html><html data-theme="${theme}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>${allCss}</style></head><body style="margin:0"><div class="terminal-os" data-look="${look}" data-density="comfortable"><div class="shell variant-a"><div class="shell-overlay" style="position:fixed;inset:0;display:grid;place-items:center;padding:12px;">${simSheetHtml}</div></div></div></body></html>`)
          const sim = await page.evaluate(() => {
            const rect = (sel: string) => {
              const el = document.querySelector<HTMLElement>(sel)
              if (!el) return null
              const r = el.getBoundingClientRect()
              return { width: Math.round(r.width), height: Math.round(r.height) }
            }
            return {
              pinInput: rect('[data-sim-pin-input]'),
              showPin: rect('[data-action="sim-toggle-pin-visibility"]'),
              cancel: rect('[data-action="sim-cancel-unlock"]'),
              submit: rect('[data-action="sim-submit-pin"]'),
            }
          })
          assert.ok(sim.pinInput && sim.pinInput.height >= 44, `${theme}: SIM PIN input >= 44px (got ${sim.pinInput?.height})`)
          assert.ok(sim.showPin && sim.showPin.width >= 44 && sim.showPin.height >= 44, `${theme}: Show PIN toggle >= 44x44px (got ${sim.showPin?.width}x${sim.showPin?.height})`)
          assert.ok(sim.cancel && sim.cancel.height >= 44, `${theme}: SIM Cancel >= 44px (got ${sim.cancel?.height})`)
          assert.ok(sim.submit && sim.submit.height >= 44, `${theme}: SIM Unlock >= 44px (got ${sim.submit?.height})`)
        }
        await page.close()
      }
    }
    const wide = await browser.newPage({ viewport: { width: 1440, height: 900 }, colorScheme: "light" })
    await wide.setContent(`<!doctype html><html data-theme="light"><head><meta charset="utf-8"><style>${allCss}</style></head><body style="margin:0"><div class="terminal-os" data-look="original" data-density="comfortable"><button type="button" class="button-danger" data-solid="true" data-wide-danger="true">Delete</button><button type="button" class="button-inverted" data-wide-primary="true">Save</button></div></body></html>`)
    const wideHeights = await wide.evaluate(() => ({
      danger: Math.round(document.querySelector<HTMLElement>('[data-wide-danger="true"]')!.getBoundingClientRect().height),
      primary: Math.round(document.querySelector<HTMLElement>('[data-wide-primary="true"]')!.getBoundingClientRect().height),
    }))
    assert.equal(wideHeights.danger, 28, "wide 1440px: .button-danger stays 28px")
    assert.equal(wideHeights.primary, 28, "wide 1440px: .button-inverted stays 28px")
    await wide.close()
  } finally {
    await browser.close()
  }
})
