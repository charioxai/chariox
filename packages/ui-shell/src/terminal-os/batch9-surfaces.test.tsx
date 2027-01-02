// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 9 (#61-#63): quiet Agents Panel loading, shared overview backdrop, PhoneFiles delayed loading mark, and phone call banner/SIM 44px touch targets.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act, cleanup, render } from "@testing-library/react"
import { createDataStore, isAssistantsLoading, phoneStatusResource, type CallSnapshot, type KernelConnectivity, type KernelId, type KernelsState, type Navigator, type OutlineKernel, type PhoneStatus } from "@chariox/terminal-domain"
import { stylesheet } from "../styles.js"
import { terminalOsStyles } from "./styles.js"
import { phoneTypeStyles } from "./phone-type-styles.js"
import { DataProvider } from "./data/data-context.js"
import { AssistantsMenuSection } from "./agents-panel/agents-panel-parts.js"
import { overviewStyles } from "./overview-styles.js"
import { workflowStyles } from "./workflows/workflow-styles.js"
import { OpenCallAgentRemedyContext } from "./pane-turn-info.js"
import { callAgentWhyStyles } from "./programs/phone/call-agent-why.js"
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
  assert.ok(container.querySelector(".agents-section-title small") === null)
  assert.ok(container.querySelector("[data-assistants-empty]") === null)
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
  assert.ok(container.querySelector(".loading-mark") === null)
})

test("Batch 9 #62: CompactPersonCallBanner phone 44px controls override base compact rules in cascade order", () => {
  const baseActionsIndex = personCallBannerStyles.indexOf(".terminal-os .person-call-banner-actions > button {")
  const baseCollapseIndex = personCallBannerStyles.indexOf(".terminal-os .person-call-banner-collapse {")
  assert.ok(baseActionsIndex >= 0, "base action button rule exists")
  assert.ok(baseCollapseIndex >= 0, "base collapse button rule exists")
  const afterBase = personCallBannerStyles.slice(Math.max(baseActionsIndex, baseCollapseIndex))
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.terminal-os\s+\.person-call-banner-actions\s*\{[^}]*display:\s*grid;\s*grid-template-columns:\s*repeat\(2,\s*minmax\(0,\s*1fr\)\);/,
  )
  assert.match(
    afterBase,
    /@media \(max-width: 700px\)\s*\{[\s\S]*\.terminal-os\s+\.person-call-banner-actions\s*>\s*\.person-call-control\[data-action="phone-hand-to-agent"\],\s*\.terminal-os\s+\.person-call-banner-actions\s*>\s*\.button-danger\[data-action="phone-hangup"\]\s*\{[^}]*grid-column:\s*1\s*\/\s*-1;/,
  )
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

test("Batch 9 #62/#63 real browser (390/360/344/320px, light & dark, English/Muted/German/Finnish + live state transitions): call banner keeps Hang up in a fixed place across Mute/Speaker/Hold/busy changes with zero spill/overlap, accurate edge clicks, full readable labels >= 44px, red/main buttons >= 44px, SIM PIN >= 44px", async t => {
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
    number: "+1 555 0199",
    contact_name: "Test caller",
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
  const mutedCall: CallSnapshot = {
    ...initialCall,
    call_id: "c-4989-muted",
    muted: true,
  } as unknown as CallSnapshot
  store.put(phoneStatusResource, kernel.id, undefined, {
    voice_capable: true,
    open_calls: [initialCall, longNameCall, mutedCall],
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

  const mutedRender = render(
    <DataProvider store={store}>
      <CompactPersonCallBanner navigator={nav} kernel={kernel} callId="c-4989-muted" initialCall={mutedCall} nowMs={43_000} expanded={false} />
    </DataProvider>,
  )
  const mutedBannerHtml = mutedRender.container.innerHTML
  mutedRender.unmount()

  const replaceLabels = (html: string, id: string, labels: readonly [string, string, string, string]) =>
    html
      .replace(`data-person-call-banner="c-4989"`, `data-person-call-banner="${id}"`)
      .replace(">Mute<", `>${labels[0]}<`)
      .replace(">Speaker<", `>${labels[1]}<`)
      .replace(">Let agent take over<", `>${labels[2]}<`)
      .replace(">Hang up<", `>${labels[3]}<`)
  const germanBannerHtml = replaceLabels(compactBannerHtml, "c-4989-de", ["Stummschalten", "Lautsprecher", "Agent übernehmen lassen", "Auflegen"])
  const finnishBannerHtml = replaceLabels(compactBannerHtml, "c-4989-fi", ["Mykistä", "Kaiutin", "Anna agentin jatkaa", "Lopeta puhelu"])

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

  const blockedStore = createDataStore({ principal: "test-user", persistence: null })
  t.after(() => { blockedStore.close() })
  blockedStore.put(phoneStatusResource, kernel.id, undefined, {
    voice_capable: true,
    open_calls: [initialCall],
    missed_count: 0,
    policy: {},
  } as unknown as PhoneStatus)
  const blockedRender = render(
    <DataProvider store={blockedStore}>
      <OpenCallAgentRemedyContext.Provider value={() => {}}>
        <CompactPersonCallBanner navigator={nav} kernel={kernel} callId="c-4989" initialCall={initialCall} nowMs={43_000} expanded={false} />
      </OpenCallAgentRemedyContext.Provider>
    </DataProvider>,
  )
  const blockedBeforeHtml = blockedRender.container.innerHTML.replace(`data-person-call-banner="c-4989"`, `data-person-call-banner="c-4989-blocked-before"`)
  const blockedTap = blockedRender.container.querySelector<HTMLButtonElement>('[data-action="phone-hand-to-agent"]')!
  assert.ok(blockedTap, "unavailable call still renders Let agent take over")
  await act(async () => { blockedTap.click() })
  assert.ok(blockedRender.container.querySelector("[data-hand-over-blocked]"), "tapping unavailable Let agent take over sets data-hand-over-blocked")
  assert.ok(blockedRender.container.querySelector("[data-call-agent-why]"), "tapping unavailable Let agent take over reveals CallAgentWhy")
  const blockedAfterHtml = blockedRender.container.innerHTML.replace(`data-person-call-banner="c-4989"`, `data-person-call-banner="c-4989-blocked-after"`)
  // Reconnecting after status drops keeps Let agent take over & CallAgentWhy steady without blinking out.
  const reconnectingKernel = { ...kernel, connectivity: { state: "reconnecting", reason: "dropped" } } as unknown as OutlineKernel
  blockedRender.rerender(
    <DataProvider store={blockedStore}>
      <OpenCallAgentRemedyContext.Provider value={() => {}}>
        <CompactPersonCallBanner navigator={nav} kernel={reconnectingKernel} callId="c-4989" initialCall={initialCall} reconnecting={true} nowMs={43_000} expanded={false} />
      </OpenCallAgentRemedyContext.Provider>
    </DataProvider>,
  )
  assert.ok(blockedRender.container.querySelector('[data-action="phone-hand-to-agent"]'), "reconnecting preserves Let agent take over instead of unmounting it")
  assert.ok(blockedRender.container.querySelector("[data-call-agent-why]"), "reconnecting preserves revealed CallAgentWhy")
  blockedRender.unmount()

  // Even when status has never arrived (handOverUnavailable === undefined) so Let agent take over is unmounted, Hang up stays in Row 3.
  const noStatusStore = createDataStore({ principal: "test-user", persistence: null })
  t.after(() => { noStatusStore.close() })
  const noHandOverRender = render(
    <DataProvider store={noStatusStore}>
      <CompactPersonCallBanner navigator={nav} kernel={reconnectingKernel} callId="c-4989" initialCall={initialCall} reconnecting={true} nowMs={43_000} expanded={false} />
    </DataProvider>,
  )
  assert.ok(noHandOverRender.container.querySelector('[data-action="phone-hand-to-agent"]') === null, "cold reconnect without status omits Let agent take over")
  const noHandOverHtml = noHandOverRender.container.innerHTML.replace(`data-person-call-banner="c-4989"`, `data-person-call-banner="c-4989-no-handover"`)
  noHandOverRender.unmount()

  const allCss = [stylesheet, terminalOsStyles, phoneTypeStyles, callAgentWhyStyles, personCallBannerStyles, simUnlockStyles, incomingCallStyles].join("\n")
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  try {
    for (const [theme, look] of [["light", "original"], ["dark", "catppuccin-mocha"]] as const) {
      for (const width of [390, 360, 344, 320] as const) {
        const page = await browser.newPage({ viewport: { width, height: 2600 }, isMobile: true, hasTouch: true, colorScheme: theme })
        await page.setContent(`<!doctype html><html data-theme="${theme}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>${allCss}</style></head><body style="margin:0"><div class="terminal-os" data-look="${look}" data-density="comfortable"><div class="shell variant-a" data-has-call-dock="true"><div class="person-call-dock-layer">${compactBannerHtml}${longNameBannerHtml}${mutedBannerHtml}${germanBannerHtml}${finnishBannerHtml}${blockedBeforeHtml}${blockedAfterHtml}${noHandOverHtml}${expandedBannerHtml}</div><div style="position:fixed;bottom:16px;left:16px;display:flex;gap:8px;"><button type="button" class="button-danger" data-solid="true" data-standalone-danger="true">Delete</button><button type="button" class="button-danger button-compact" data-standalone-danger-compact="true">Remove</button><button type="button" class="button-inverted" data-standalone-primary="true">Save</button><button type="button" class="button-inverted button-compact" data-standalone-primary-compact="true">Apply</button></div></div></div></body></html>`)
        const banner = await page.evaluate(() => {
          const rect = (sel: string) => {
            const el = document.querySelector<HTMLElement>(sel)
            if (!el) return null
            const r = el.getBoundingClientRect()
            return { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height }
          }
          const measureBanner = (id: string) => {
            const root = document.querySelector<HTMLElement>(`[data-person-call-banner="${id}"]`)!
            const buttons = [...root.querySelectorAll<HTMLButtonElement>(".person-call-banner-actions > button")].map(btn => {
              const r = btn.getBoundingClientRect()
              const span = btn.querySelector<HTMLElement>("span")
              const sr = span ? { scrollWidth: span.scrollWidth, clientWidth: span.clientWidth, text: span.textContent ?? "" } : null
              const y = r.top + r.height / 2
              const hitAt = (x: number) => document.elementFromPoint(x, y)?.closest("button")?.getAttribute("data-action") ?? null
              return {
                action: btn.getAttribute("data-action") ?? "",
                left: r.left,
                top: r.top,
                right: r.right,
                bottom: r.bottom,
                width: r.width,
                height: r.height,
                scrollWidth: btn.scrollWidth,
                clientWidth: btn.clientWidth,
                span: sr,
                hitLeft: hitAt(r.left + 2),
                hitCenter: hitAt(r.left + r.width / 2),
                hitRight: hitAt(r.right - 2),
              }
            })
            return {
              buttons,
              head: rect(`[data-person-call-banner="${id}"] .person-call-banner-head`),
            }
          }
          const root = document.querySelector<HTMLElement>('[data-person-call-banner="c-4989"]')!
          const muteBtn = root.querySelector<HTMLButtonElement>('[data-action="phone-mute"]')!
          const muteSpan = muteBtn.querySelector<HTMLElement>("span")!
          const speakerBtn = root.querySelector<HTMLButtonElement>('[data-action="phone-speaker"]')!
          const hangupBtn = root.querySelector<HTMLButtonElement>('[data-action="phone-hangup"]')!
          const meta = root.querySelector<HTMLElement>(".person-call-banner-meta")!
          const snapRects = () => Object.fromEntries(
            [...root.querySelectorAll<HTMLButtonElement>(".person-call-banner-actions > button")].map(btn => {
              const r = btn.getBoundingClientRect()
              return [btn.getAttribute("data-action") ?? "", { left: r.left, top: r.top, right: r.right, bottom: r.bottom, width: r.width, height: r.height }]
            }),
          )
          const transitions: Array<readonly [string, ReturnType<typeof snapRects>]> = [["initial", snapRects()]]
          // Toggle Mute (busy -> Unmute)
          muteBtn.setAttribute("aria-busy", "true")
          transitions.push(["mute-busy", snapRects()])
          muteBtn.removeAttribute("aria-busy")
          muteBtn.setAttribute("aria-pressed", "true")
          muteSpan.textContent = "Muted"
          transitions.push(["muted", snapRects()])
          // Toggle Speaker (busy -> active)
          speakerBtn.setAttribute("aria-busy", "true")
          transitions.push(["speaker-busy", snapRects()])
          speakerBtn.removeAttribute("aria-busy")
          speakerBtn.setAttribute("aria-pressed", "true")
          transitions.push(["speaker-on", snapRects()])
          // Hold / Reconnecting state change in banner header
          root.setAttribute("data-reconnecting", "true")
          const sep = document.createElement("span")
          sep.setAttribute("aria-hidden", "true")
          sep.textContent = "·"
          const reconn = document.createElement("span")
          reconn.setAttribute("data-call-reconnecting", "")
          reconn.textContent = "Reconnecting"
          meta.append(sep, reconn)
          transitions.push(["hold-reconnecting", snapRects()])
          // Hang up busy spinner
          hangupBtn.setAttribute("aria-busy", "true")
          transitions.push(["hangup-busy", snapRects()])
          // Restore initial state before static variant checks
          hangupBtn.removeAttribute("aria-busy")
          sep.remove(); reconn.remove(); root.removeAttribute("data-reconnecting")
          speakerBtn.setAttribute("aria-pressed", "false")
          muteBtn.setAttribute("aria-pressed", "false")
          muteSpan.textContent = "Mute"
          // Transition: tapping unavailable Let agent take over (sets data-hand-over-blocked + CallAgentWhy)
          const rowEl = root.querySelector<HTMLElement>(".person-call-banner-row")!
          const leadEl = root.querySelector<HTMLElement>(".person-call-banner-lead")!
          const handOverForm = leadEl.querySelector<HTMLElement>(".person-call-banner-hand-over")
          handOverForm?.remove()
          rowEl.setAttribute("data-hand-over-blocked", "")
          leadEl.setAttribute("data-hand-over-blocked", "")
          const whyBtn = document.createElement("button")
          whyBtn.type = "button"
          whyBtn.className = "call-agent-why"
          whyBtn.setAttribute("data-call-agent-why", "")
          whyBtn.textContent = "Choose a call agent in Phone settings."
          leadEl.append(whyBtn)
          transitions.push(["hand-over-blocked", snapRects()])
          const whyRect = whyBtn.getBoundingClientRect()
          const blockedWhy = {
            left: whyRect.left,
            top: whyRect.top,
            right: whyRect.right,
            bottom: whyRect.bottom,
            width: whyRect.width,
            height: whyRect.height,
          }
          // Transition: Let agent take over unmounts completely (e.g. handOverUnavailable === undefined during reconnect)
          const handOverBtn = root.querySelector<HTMLButtonElement>('[data-action="phone-hand-to-agent"]')!
          handOverBtn.remove()
          transitions.push(["hand-over-unmounted", snapRects()])
          // Restore DOM back to initial before static variant checks
          whyBtn.remove()
          rowEl.removeAttribute("data-hand-over-blocked")
          leadEl.removeAttribute("data-hand-over-blocked")
          if (handOverForm) leadEl.append(handOverForm)
          root.querySelector(".person-call-banner-actions")!.insertBefore(handOverBtn, hangupBtn)
          return {
            scrollWidth: document.documentElement.scrollWidth,
            transitions,
            blockedWhy,
            variants: [
              ["number", measureBanner("c-4989")],
              ["longName", measureBanner("c-4989-long")],
              ["muted", measureBanner("c-4989-muted")],
              ["german", measureBanner("c-4989-de")],
              ["finnish", measureBanner("c-4989-fi")],
              ["blockedBefore", measureBanner("c-4989-blocked-before")],
              ["blockedAfter", measureBanner("c-4989-blocked-after")],
            ] as const,
            noHandOver: measureBanner("c-4989-no-handover"),
            collapse: rect('[data-call-banner-mode="expanded"] [data-action="collapse-call-banner"]'),
            standaloneDanger: rect('[data-standalone-danger="true"]'),
            standaloneDangerCompact: rect('[data-standalone-danger-compact="true"]'),
            standalonePrimary: rect('[data-standalone-primary="true"]'),
            standalonePrimaryCompact: rect('[data-standalone-primary-compact="true"]'),
          }
        })
        assert.ok(banner.scrollWidth <= width, `${theme}@${width}: no horizontal overflow (scrollWidth=${banner.scrollWidth})`)
        const baseState = banner.transitions[0]![1]
        const baseHangup = baseState["phone-hangup"]!
        for (const [stateName, rects] of banner.transitions) {
          const curHangup = rects["phone-hangup"]!
          for (const key of ["left", "top", "right", "bottom", "width", "height"] as const) {
            assert.ok(
              Math.abs(curHangup[key] - baseHangup[key]) <= 0.5,
              `${theme}@${width} transition "${stateName}": Hang up ${key} moved (${baseHangup[key]} -> ${curHangup[key]})`,
            )
          }
          for (const [action, r] of Object.entries(rects)) {
            if (action === "phone-hangup") continue
            const separated = r.right <= baseHangup.left + 0.5 || baseHangup.right <= r.left + 0.5 || r.bottom <= baseHangup.top + 0.5 || baseHangup.bottom <= r.top + 0.5
            assert.ok(
              separated,
              `${theme}@${width} transition "${stateName}": ${action} [${r.left},${r.top},${r.right},${r.bottom}] entered Hang up's place [${baseHangup.left},${baseHangup.top},${baseHangup.right},${baseHangup.bottom}]`,
            )
            const baseR = baseState[action]!
            for (const key of ["left", "top", "right", "bottom"] as const) {
              assert.ok(
                Math.abs(r[key] - baseR[key]) <= 0.5,
                `${theme}@${width} transition "${stateName}": ${action} ${key} shifted (${baseR[key]} -> ${r[key]})`,
              )
            }
          }
        }
        assert.ok(banner.blockedWhy.top >= baseHangup.bottom - 0.5, `${theme}@${width}: CallAgentWhy stands below Hang up (why.top=${banner.blockedWhy.top} hangup.bottom=${baseHangup.bottom})`)
        assert.ok(banner.blockedWhy.width >= baseHangup.width - 1, `${theme}@${width}: CallAgentWhy spans full row width (why.width=${banner.blockedWhy.width} hangup.width=${baseHangup.width})`)
        assert.ok(banner.blockedWhy.left >= 0 && banner.blockedWhy.right <= width + 0.5, `${theme}@${width}: CallAgentWhy stays inside viewport [${banner.blockedWhy.left}..${banner.blockedWhy.right}]`)
        assert.ok(banner.blockedWhy.height >= 44, `${theme}@${width}: interactive CallAgentWhy button >= 44px (got ${banner.blockedWhy.height})`)
        // Compare standalone rendered blockedBefore vs blockedAfter (real CompactPersonCallBanner click) & cold reconnect without Let agent take over.
        const blockedBefore = banner.variants.find(([k]) => k === "blockedBefore")![1]
        const blockedAfter = banner.variants.find(([k]) => k === "blockedAfter")![1]
        const blockedBeforeHangup = blockedBefore.buttons.find(b => b.action === "phone-hangup")!
        const blockedAfterHangup = blockedAfter.buttons.find(b => b.action === "phone-hangup")!
        assert.ok(
          Math.abs(blockedAfterHangup.width - blockedBeforeHangup.width) <= 0.5 && blockedAfterHangup.width >= width - 20,
          `${theme}@${width}: real blocked click keeps Hang up full width (${blockedBeforeHangup.width} -> ${blockedAfterHangup.width})`,
        )
        const noHandOverHangup = banner.noHandOver.buttons.find(b => b.action === "phone-hangup")!
        const noHandOverMute = banner.noHandOver.buttons.find(b => b.action === "phone-mute")!
        assert.equal(banner.noHandOver.buttons.length, 3, `${theme}@${width}: cold reconnect without status renders 3 controls`)
        assert.ok(
          Math.abs((noHandOverHangup.top - noHandOverMute.top) - (baseHangup.top - baseState["phone-mute"]!.top)) <= 0.5,
          `${theme}@${width}: unmounted Let agent take over keeps Hang up at identical vertical offset from Row 1 (${noHandOverHangup.top - noHandOverMute.top} vs ${baseHangup.top - baseState["phone-mute"]!.top})`,
        )
        for (const [kind, b] of banner.variants) {
          assert.equal(b.buttons.length, 4, `${theme}@${width} ${kind}: 4 call actions rendered`)
          assert.ok(b.head && b.head.right <= width, `${theme}@${width} ${kind}: caller head fits inside ${width}px viewport`)
          for (const btn of b.buttons) {
            assert.ok(btn.height >= 44 && btn.width >= 44, `${theme}@${width} ${kind} ${btn.action}: >=44x44px (got ${Math.round(btn.width)}x${Math.round(btn.height)})`)
            assert.ok(btn.left >= 0 && btn.right <= width + 0.5, `${theme}@${width} ${kind} ${btn.action}: fits inside viewport [${btn.left}..${btn.right}]`)
            assert.ok(btn.scrollWidth <= btn.clientWidth + 1, `${theme}@${width} ${kind} ${btn.action}: label must not spill outside border (scrollW=${btn.scrollWidth} clientW=${btn.clientWidth})`)
            if (btn.span) {
              assert.ok(btn.span.scrollWidth <= btn.span.clientWidth + 1, `${theme}@${width} ${kind} ${btn.action}: full label "${btn.span.text}" stays readable without cut-off (scrollW=${btn.span.scrollWidth} clientW=${btn.span.clientWidth})`)
            }
            assert.equal(btn.hitLeft, btn.action, `${theme}@${width} ${kind} ${btn.action}: left edge click hits own button`)
            assert.equal(btn.hitCenter, btn.action, `${theme}@${width} ${kind} ${btn.action}: center click hits own button`)
            assert.equal(btn.hitRight, btn.action, `${theme}@${width} ${kind} ${btn.action}: right edge click hits own button (got ${btn.hitRight})`)
          }
          // Pairwise non-overlap between every pair of buttons.
          for (let i = 0; i < b.buttons.length; i++) {
            for (let j = i + 1; j < b.buttons.length; j++) {
              const a = b.buttons[i]!, c = b.buttons[j]!
              const separated = a.right <= c.left + 0.5 || c.right <= a.left + 0.5 || a.bottom <= c.top + 0.5 || c.bottom <= a.top + 0.5
              assert.ok(separated, `${theme}@${width} ${kind}: ${a.action} and ${c.action} must never overlap`)
            }
          }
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

    const mid = await browser.newPage({ viewport: { width: 760, height: 600 }, colorScheme: "light" })
    await mid.setContent(`<!doctype html><html data-theme="light"><head><meta charset="utf-8"><style>${allCss}</style></head><body style="margin:0"><div class="terminal-os" data-look="original" data-density="comfortable"><div class="shell variant-a" data-has-call-dock="true"><div class="person-call-dock-layer">${blockedAfterHtml}</div></div></div></body></html>`)
    const midRowWidth = await mid.evaluate(() => document.querySelector<HTMLElement>(".person-call-banner-row")!.getBoundingClientRect().width)
    assert.ok(midRowWidth >= 700, `desktop 760px with data-hand-over-blocked keeps full row width (got ${midRowWidth})`)
    await mid.close()
  } finally {
    await browser.close()
  }
})
