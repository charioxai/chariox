import assert from "node:assert/strict"
import fs from "node:fs"
import { join } from "node:path"
import { test } from "node:test"
import { renderToStaticMarkup } from "react-dom/server"
import { AppConfirmationSummary } from "./app-confirmation-card.js"
import { shellFontFaceSpecs } from "./fonts.js"
import { InteractionCards } from "./interaction-cards.js"
import { notificationCenterStyles } from "./notification-center/notification-center-styles.js"
import { phoneTypeStyles } from "./phone-type-styles.js"
import { terminalOsStyles } from "./styles.js"
import { paintTheme } from "./theme-paint.js"

const chromePath = ["/opt/google/chrome/chrome", "/usr/bin/chromium", "/usr/bin/google-chrome"].find(path => fs.existsSync(path))
const fontDir = join(import.meta.dirname, "../../src/assets/fonts")
const fontFiles = new Map(shellFontFaceSpecs.map(asset => [asset.file, { ...asset, path: join(fontDir, asset.file) }]))

test("the values on a confirmation card start in one column, also beside a long label", { skip: chromePath ? false : "Chrome is not installed" }, async () => {
  const preview = [{ label: "To", value: "alice@example.test" }, { label: "A much longer label", value: "imap.example.test" }, { label: "Next", value: "Sign in" }]
  const confirmation = { installationId: "mail", appId: "com.chariox.mail", appName: "Mail", publisherId: "com.chariox", publisherName: "Chariox", actionName: "mail_send", groupName: "Send mail", labels: [], input: "{}", preview }
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath!, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  try {
    const page = await browser.newPage({ viewport: { width: 360, height: 400 } })
    for (const className of ["work-preview-rows", "center-card-preview"]) {
      await page.setContent(`<style>${terminalOsStyles}${notificationCenterStyles}</style><div class="terminal-os">${renderToStaticMarkup(<AppConfirmationSummary confirmation={confirmation} className={className} />)}</div>`)
      const lefts = await page.evaluate(() => [...document.querySelectorAll("dd")].map(value => value.getBoundingClientRect().left))
      assert.equal(lefts.length, 3)
      assert.equal(new Set(lefts).size, 1, `${className}: ${lefts.join(", ")}`)
    }
  } finally { await browser.close() }
})

const shortConfirmation = {
  installationId: "calendar",
  appId: "com.chariox.calendar",
  appName: "Calendar",
  publisherId: "com.chariox",
  publisherName: "Chariox",
  actionName: "reply_invitation",
  groupName: "Invite and answer people",
  labels: ["sends_to_others"] as const,
  input: "{}",
  preview: [
    { label: "Event", value: "Design review" },
    { label: "When", value: "Dec 30, 02:30 – 03:30" },
  ],
}

const longConfirmation = {
  ...shortConfirmation,
  preview: [
    { label: "Event", value: "Quarterly architecture and mobile layout review with external partners" },
    { label: "When", value: "30 dic, 02:30 – 03:30 (Europe/Madrid)\n2026-12-30T01:30:00.000Z – 2026-12-30T02:30:00.000Z" },
    { label: "Response", value: "accepted" },
    { label: "Organizer", value: "host@example.invalid" },
    { label: "Guests", value: "me@example.invalid, design@example.invalid, mobile@example.invalid" },
    { label: "Location", value: "Room 4, Building B, Floor 3" },
    { label: "Availability", value: "Busy" },
    { label: "Alerts", value: "10 minutes before, 30 minutes before" },
    { label: "Agenda", value: "1. Confirm phone answer buttons never clip\n2. Review local time ranges\n3. Check scrolling details" },
    { label: "Calendar", value: "Work · Primary" },
    { label: "Visibility", value: "Default" },
    { label: "Conference", value: "https://meet.example.invalid/quarterly-mobile-layout-review" },
    { label: "Dial-in", value: "Room bridge #402 · PIN provided on join" },
    { label: "Attachments", value: "layout-spec.pdf, phone-390-measurements.png, agenda-notes.md" },
    { label: "Reminders", value: "Desktop notification and phone banner" },
    { label: "Notes", value: "Please review all attached screenshots before the call starts so decisions can be recorded immediately." },
  ],
}

function makeInteraction(confirmation: typeof shortConfirmation, title?: string) {
  return {
    id: "app-confirm-1",
    cardType: "app_view_confirmation" as const,
    kind: "choice" as const,
    level: "agent" as const,
    requestedAtMs: Date.UTC(2026, 11, 30, 9, 10, 0),
    title: title ?? "Calendar: Invite and answer people?",
    message: "Calendar: Invite and answer people?",
    agentId: "courier",
    choices: [
      { id: "allow_once", label: "Once" },
      { id: "allow_agent", label: "Always for this agent" },
      { id: "deny", label: "No" },
    ],
    appConfirmation: confirmation,
  }
}

test("Row 3141: conversation confirmation card keeps all answers wholly visible at 390 and 1440 (light/dark, short/long) with 44px phone touch targets while details scroll", { skip: chromePath ? false : "Chrome is not installed", timeout: 60_000 }, async () => {
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath!, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  const shotDir = process.env.ROW3141_SHOT_DIR || ""
  if (shotDir) fs.mkdirSync(shotDir, { recursive: true })
  const styles = `${terminalOsStyles}\n${phoneTypeStyles}`
  const noopActions = {
    answer: async () => {},
    agentName: () => "courier",
  }

  try {
    const cases: Array<{ width: number; height: number; paneWidth: number; paneHeight: number; themeId: string; mode: string; length: "short" | "long" }> = []
    for (const vp of [
      { width: 390, height: 844, paneWidth: 330, paneHeight: 600 },
      { width: 1440, height: 900, paneWidth: 620, paneHeight: 680 },
    ]) {
      for (const [themeId, mode] of [["original", "light"], ["catppuccin-mocha", "dark"]] as const) {
        for (const length of ["short", "long"] as const) {
          cases.push({ ...vp, themeId, mode, length })
        }
      }
    }

    for (const c of cases) {
      const tag = `${c.width}-${c.mode}-${c.length}`
      const interaction = makeInteraction(c.length === "short" ? shortConfirmation : longConfirmation)
      const cardHtml = renderToStaticMarkup(
        <InteractionCards
          roomId="room-1"
          interactions={[interaction] as never}
          actions={noopActions as never}
        />,
      )
      const context = await browser.newContext({ viewport: { width: c.width, height: c.height }, deviceScaleFactor: 2 })
      const page = await context.newPage()
      await page.route("http://127.0.0.1:4198/**", route => {
        const url = new URL(route.request().url())
        const match = url.pathname.match(/\/assets\/fonts\/(.+)$/)
        if (match && fontFiles.has(match[1]!)) {
          const asset = fontFiles.get(match[1]!)!
          return route.fulfill({ contentType: asset.mime, body: fs.readFileSync(asset.path) })
        }
        if (url.pathname === "/") {
          return route.fulfill({
            contentType: "text/html; charset=utf-8",
            body: `<!doctype html><html><head><style>${styles}
              body { margin: 0; padding: 12px; background: var(--desktop, #f3ede2); }
              #pane { width: ${c.paneWidth}px; height: ${c.paneHeight}px; }
              #pane > .agent-terminal { flex: 1 1 0; padding: 12px; overflow: auto; }
            </style></head><body>
              <div class="terminal-os" id="host">
                <div class="shell variant-a">
                  <div class="agent-pane pane-active" id="pane">
                    <div class="agent-terminal"><p>DRILL_RESULT:[]</p></div>
                    <section class="agent-work-stack" data-agent-work-stack data-has-work-choice="true">${cardHtml}</section>
                  </div>
                </div>
              </div>
            </body></html>`,
          })
        }
        return route.abort()
      })
      await page.goto("http://127.0.0.1:4198/")
      // Apply real theme CSS variables onto #host
      const vars: Array<[string, string]> = []
      const docVars: Array<[string, string]> = []
      const themeHost = {
        style: { setProperty: (k: string, v: string) => vars.push([k, v]), removeProperty: () => {} },
        dataset: {} as Record<string, string>,
        ownerDocument: { documentElement: { style: { setProperty: (k: string, v: string) => docVars.push([k, v]), removeProperty: () => {} }, dataset: {} as Record<string, string> } },
      }
      paintTheme(themeHost as never, c.themeId)
      await page.evaluate(({ entries, docEntries, ds }) => {
        const host = document.getElementById("host")!
        for (const [k, v] of docEntries) document.documentElement.style.setProperty(k, v)
        for (const [k, v] of entries) host.style.setProperty(k, v)
        for (const [k, v] of Object.entries(ds)) host.dataset[k] = v
      }, { entries: vars, docEntries: docVars, ds: themeHost.dataset })
      await page.evaluate(() => document.fonts.ready)

      if (shotDir) {
        const box = await page.locator("#pane").boundingBox()
        await page.screenshot({ path: join(shotDir, `${tag}.png`), clip: box ?? undefined })
      }

      const m = await page.evaluate(() => {
        const pane = document.getElementById("pane")!.getBoundingClientRect()
        const stackEl = document.querySelector<HTMLElement>(".agent-work-stack")!
        const stack = stackEl.getBoundingClientRect()
        const itemEl = document.querySelector<HTMLElement>(".agent-work-item")!
        const item = itemEl.getBoundingClientRect()
        const previewEl = document.querySelector<HTMLElement>(".work-preview-rows")!
        const preview = previewEl.getBoundingClientRect()
        const previewCs = getComputedStyle(previewEl)
        const dds = [...previewEl.querySelectorAll("dd")].map(dd => Math.round(dd.getBoundingClientRect().left))
        const buttons = [...itemEl.querySelectorAll<HTMLButtonElement>(".work-actions button.work-choice")].map(b => {
          const r = b.getBoundingClientRect()
          return { text: b.textContent?.trim(), top: r.top, bottom: r.bottom, left: r.left, right: r.right, height: r.height, width: r.width }
        })
        const beforeScrollTop = previewEl.scrollTop
        previewEl.scrollTop = previewEl.scrollHeight
        const afterScrollTop = previewEl.scrollTop
        previewEl.scrollTop = 0
        return {
          pane, stack, item, preview,
          stackScrollTop: stackEl.scrollTop,
          stackScrollHeight: stackEl.scrollHeight,
          stackClientHeight: stackEl.clientHeight,
          previewScrollHeight: previewEl.scrollHeight,
          previewClientHeight: previewEl.clientHeight,
          previewOverflowY: previewCs.overflowY,
          scrolledDetails: afterScrollTop > beforeScrollTop,
          ddLefts: dds,
          buttons,
        }
      })

      assert.equal(m.buttons.length, 3, `${tag}: expected 3 answer buttons`)
      assert.equal(new Set(m.ddLefts).size, 1, `${tag}: preview values must stay aligned in one column (${m.ddLefts.join(", ")})`)
      for (const btn of m.buttons) {
        assert.ok(btn.top >= m.stack.top - 0.5, `${tag}: button "${btn.text}" top (${btn.top}) clipped above stack (${m.stack.top})`)
        assert.ok(btn.bottom <= m.stack.bottom + 0.5, `${tag}: button "${btn.text}" bottom (${btn.bottom}) clipped below stack (${m.stack.bottom})`)
        assert.ok(btn.bottom <= m.item.bottom + 0.5, `${tag}: button "${btn.text}" bottom (${btn.bottom}) clipped below item (${m.item.bottom})`)
        assert.ok(btn.bottom <= m.pane.bottom + 0.5, `${tag}: button "${btn.text}" bottom (${btn.bottom}) clipped below pane (${m.pane.bottom})`)
        assert.ok(btn.right <= m.stack.right + 1, `${tag}: button "${btn.text}" right (${btn.right}) clipped past stack (${m.stack.right})`)
        if (c.width <= 700) {
          assert.ok(btn.height >= 44, `${tag}: phone button "${btn.text}" touch height must be >= 44px, got ${btn.height}`)
        }
      }
      if (c.length === "long") {
        assert.ok(["auto", "scroll"].includes(m.previewOverflowY), `${tag}: details box must scroll on long question, got overflow-y=${m.previewOverflowY}`)
        assert.ok(m.previewScrollHeight > m.previewClientHeight, `${tag}: long question details must overflow inside preview box (${m.previewScrollHeight} vs ${m.previewClientHeight})`)
        assert.ok(m.scrolledDetails, `${tag}: details box must actually scroll`)
      }
      if (c.length === "short") {
        assert.ok(m.previewScrollHeight <= m.previewClientHeight + 1, `${tag}: short question details should not clip (${m.previewScrollHeight} vs ${m.previewClientHeight})`)
      }
      await context.close()
    }

    // Also verify an extra-long multi-line question title + long details at 390 still keeps all 3 buttons wholly visible at >=44px.
    const longTitleInteraction = makeInteraction(
      longConfirmation,
      "Calendar: Invite and answer external partners and guests for the quarterly architecture, accessibility, and phone layout review meeting?",
    )
    const longTitleHtml = renderToStaticMarkup(
      <InteractionCards roomId="room-1" interactions={[longTitleInteraction] as never} actions={noopActions as never} />,
    )
    const ctx = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 })
    const pg = await ctx.newPage()
    await pg.setContent(`<!doctype html><html><head><style>${styles}
      body { margin: 0; }
      #pane { width: 330px; height: 600px; }
      #pane > .agent-terminal { flex: 1 1 0; }
    </style></head><body><div class="terminal-os" id="host"><div class="shell variant-a"><div class="agent-pane pane-active" id="pane"><div class="agent-terminal"></div><section class="agent-work-stack" data-agent-work-stack data-has-work-choice="true">${longTitleHtml}</section></div></div></div></body></html>`)
    const lm = await pg.evaluate(() => {
      const stack = document.querySelector<HTMLElement>(".agent-work-stack")!.getBoundingClientRect()
      const buttons = [...document.querySelectorAll<HTMLButtonElement>(".work-actions button.work-choice")].map(b => {
        const r = b.getBoundingClientRect()
        return { text: b.textContent?.trim(), top: r.top, bottom: r.bottom, height: r.height }
      })
      return { stack, buttons }
    })
    assert.equal(lm.buttons.length, 3)
    for (const btn of lm.buttons) {
      assert.ok(btn.top >= lm.stack.top - 0.5 && btn.bottom <= lm.stack.bottom + 0.5, `long-title 390: button "${btn.text}" clipped`)
      assert.ok(btn.height >= 44, `long-title 390: button "${btn.text}" height ${btn.height} < 44`)
    }
    await ctx.close()

    // Multi-item stack at 390 (queued prompt + long confirmation + second confirmation): buttons must never be crushed by sibling rows,
    // preview scrolls inside each card, and the stack scrolls cleanly to reach every item.
    const secondInteraction = { ...makeInteraction(longConfirmation, "Calendar: Update another event?"), id: "app-confirm-2" }
    const multiHtml = renderToStaticMarkup(
      <InteractionCards roomId="room-1" interactions={[makeInteraction(longConfirmation), secondInteraction] as never} actions={noopActions as never} />,
    )
    const multiCtx = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 })
    const multiPage = await multiCtx.newPage()
    await multiPage.setContent(`<!doctype html><html><head><style>${styles}
      body { margin: 0; }
      #pane { width: 330px; height: 600px; }
      #pane > .agent-terminal { flex: 1 1 0; }
    </style></head><body><div class="terminal-os" id="host"><div class="shell variant-a"><div class="agent-pane pane-active" id="pane"><div class="agent-terminal"></div><section class="agent-work-stack" data-agent-work-stack data-has-work-choice="true"><div class="pane-work-status"><span class="work-kind">Queued</span><span class="work-copy"><span>Follow up on calendar invite</span></span></div>${multiHtml}</section></div></div></div></body></html>`)
    const multi = await multiPage.evaluate(() => {
      const stack = document.querySelector<HTMLElement>(".agent-work-stack")!
      const items = [...stack.querySelectorAll<HTMLElement>(".agent-work-item")]
      return {
        stackScrollable: stack.scrollHeight > stack.clientHeight,
        items: items.map(item => {
          const ir = item.getBoundingClientRect()
          const preview = item.querySelector<HTMLElement>(".work-preview-rows")!
          const btns = [...item.querySelectorAll<HTMLButtonElement>(".work-actions button.work-choice")].map(b => {
            const r = b.getBoundingClientRect()
            return { text: b.textContent?.trim(), bottom: r.bottom, height: r.height }
          })
          return { itemBottom: ir.bottom, previewScrollable: preview.scrollHeight > preview.clientHeight, btns }
        }),
      }
    })
    assert.ok(multi.stackScrollable, "multi-item 390 stack must scroll rather than crushing cards")
    assert.equal(multi.items.length, 2)
    for (const item of multi.items) {
      assert.ok(item.previewScrollable, "multi-item 390 confirmation preview must still scroll inside its card")
      for (const btn of item.btns) {
        assert.ok(btn.height >= 44, `multi-item 390: button "${btn.text}" height ${btn.height} < 44`)
        assert.ok(btn.bottom <= item.itemBottom + 0.5, `multi-item 390: button "${btn.text}" crushed/clipped inside its own item (${btn.bottom} > ${item.itemBottom})`)
      }
    }
    await multiCtx.close()

    // Empty-preview confirmation card (input: "{}", no preview, no labels) must not set data-has-inline-preview or crush actions.
    const emptyConfirmation = { ...shortConfirmation, labels: [] as const, preview: undefined, input: "{}" }
    const emptyHtml = renderToStaticMarkup(
      <InteractionCards roomId="room-1" interactions={[makeInteraction(emptyConfirmation as never)] as never} actions={noopActions as never} />,
    )
    const emptyCtx = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 })
    const emptyPage = await emptyCtx.newPage()
    await emptyPage.setContent(`<!doctype html><html><head><style>${styles}
      body { margin: 0; }
      #pane { width: 330px; height: 600px; }
      #pane > .agent-terminal { flex: 1 1 0; }
    </style></head><body><div class="terminal-os" id="host"><div class="shell variant-a"><div class="agent-pane pane-active" id="pane"><div class="agent-terminal"></div><section class="agent-work-stack" data-agent-work-choice="true" data-agent-work-stack data-has-work-choice="true">${emptyHtml}</section></div></div></div></body></html>`)
    const emptyM = await emptyPage.evaluate(() => {
      const item = document.querySelector<HTMLElement>(".agent-work-item")!
      const ir = item.getBoundingClientRect()
      const btns = [...item.querySelectorAll<HTMLButtonElement>(".work-actions button.work-choice")].map(b => {
        const r = b.getBoundingClientRect()
        return { text: b.textContent?.trim(), bottom: r.bottom, height: r.height }
      })
      return {
        hasInlinePreview: item.getAttribute("data-has-inline-preview"),
        previewEl: Boolean(item.querySelector(".work-preview-rows")),
        itemBottom: ir.bottom,
        btns,
      }
    })
    assert.equal(emptyM.hasInlinePreview, null, "empty-preview confirmation must not set data-has-inline-preview")
    assert.equal(emptyM.previewEl, false)
    for (const btn of emptyM.btns) {
      assert.ok(btn.height >= 44, `empty-preview 390: button "${btn.text}" height ${btn.height} < 44`)
      assert.ok(btn.bottom <= emptyM.itemBottom + 0.5, `empty-preview 390: button "${btn.text}" clipped`)
    }
    await emptyCtx.close()

    // Non-confirmation inline-preview cards (e.g. Row 1336 SMS approval with blockquote.card-quote) must stay flex: 0 0 auto (unshrunk).
    const smsCtx = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 })
    const smsPage = await smsCtx.newPage()
    await smsPage.setContent(`<!doctype html><html><head><style>${styles}
      body { margin: 0; }
      #pane { width: 330px; height: 600px; }
      #pane > .agent-terminal { flex: 1 1 0; }
    </style></head><body><div class="terminal-os" id="host"><div class="shell variant-a"><div class="agent-pane pane-active" id="pane"><div class="agent-terminal"></div><section class="agent-work-stack" data-agent-work-stack data-has-work-choice="true"><article class="agent-work-item" data-work-choice="true" data-has-inline-preview="true" data-card-quote="true"><span class="work-kind">Approve</span><button type="button" class="work-copy"><span>Send SMS reply</span></button><blockquote class="card-quote" style="grid-column:1/-1;margin:0;height:520px">Long SMS text</blockquote><span class="work-actions"><button type="button" class="work-icon-action work-choice primary">Send</button><button type="button" class="work-icon-action work-choice">Cancel</button></span></article></section></div></div></div></body></html>`)
    const sms = await smsPage.evaluate(() => {
      const stack = document.querySelector<HTMLElement>(".agent-work-stack")!
      const item = document.querySelector<HTMLElement>(".agent-work-item")!
      const cs = getComputedStyle(item)
      return { flexShrink: cs.flexShrink, stackScrollable: stack.scrollHeight > stack.clientHeight, itemHeight: item.getBoundingClientRect().height }
    })
    assert.equal(sms.flexShrink, "0", "non-app-confirmation inline-preview card must stay flex-shrink: 0 so #4981 SMS card scrolls via stack")
    assert.ok(sms.stackScrollable && sms.itemHeight >= 520, "non-app-confirmation card must not be shrunk/clipped")
    await smsCtx.close()

    // Low 240 px phone pane (e.g. with keyboard open): when question + two button rows exceed 65% of the pane,
    // the card itself must scroll vertically so every answer button remains reachable and >=44 px tall.
    const lowCtx = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2 })
    const lowPage = await lowCtx.newPage()
    await lowPage.setContent(`<!doctype html><html><head><style>${styles}
      body { margin: 0; }
      #pane { width: 330px; height: 240px; }
      #pane > .agent-terminal { flex: 1 1 0; }
    </style></head><body><div class="terminal-os" id="host"><div class="shell variant-a"><div class="agent-pane pane-active" id="pane"><div class="agent-terminal"></div><section class="agent-work-stack" data-agent-work-stack data-has-work-choice="true">${longTitleHtml}</section></div></div></div></body></html>`)
    const low = await lowPage.evaluate(() => {
      const stack = document.querySelector<HTMLElement>(".agent-work-stack")!
      const item = document.querySelector<HTMLElement>(".agent-work-item")!
      const cs = getComputedStyle(item)
      const itemScrollable = item.scrollHeight > item.clientHeight + 1
      const stackScrollable = stack.scrollHeight > stack.clientHeight + 1
      if (itemScrollable) item.scrollTop = item.scrollHeight
      if (stackScrollable) stack.scrollTop = stack.scrollHeight
      const sr = stack.getBoundingClientRect()
      const ir = item.getBoundingClientRect()
      const visTop = Math.max(sr.top, ir.top)
      const visBottom = Math.min(sr.bottom, ir.bottom)
      const btns = [...item.querySelectorAll<HTMLButtonElement>(".work-actions button.work-choice")].map(b => {
        const r = b.getBoundingClientRect()
        return { text: b.textContent?.trim(), top: Math.round(r.top), bottom: Math.round(r.bottom), height: Math.round(r.height) }
      })
      return {
        overflowY: cs.overflowY,
        itemClientH: item.clientHeight,
        itemScrollH: item.scrollHeight,
        itemScrollTop: item.scrollTop,
        stackClientH: stack.clientHeight,
        stackScrollH: stack.scrollHeight,
        stackScrollTop: stack.scrollTop,
        itemScrollable,
        stackScrollable,
        visTop: Math.round(visTop),
        visBottom: Math.round(visBottom),
        btns,
      }
    })
    const diag = JSON.stringify(low)
    assert.ok(["auto", "scroll"].includes(low.overflowY), `low 240px pane: card must have overflow-y auto/scroll, got ${diag}`)
    assert.equal(low.btns.length, 3)
    const lastBtn = low.btns.at(-1)!
    assert.ok(lastBtn.height >= 44, `low 240px pane: last button "${lastBtn.text}" height ${lastBtn.height} < 44 (${diag})`)
    assert.ok(lastBtn.bottom <= low.visBottom + 1 && lastBtn.top >= low.visTop - 1, `low 240px pane: last button "${lastBtn.text}" clipped (${diag})`)
    if (low.itemScrollable) {
      assert.ok(low.itemScrollTop > 0, `low 240px pane: overflowing card must actually scroll (${diag})`)
    }
    await lowCtx.close()
  } finally { await browser.close() }
})
