// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Measured in a real browser: underscores in the Terminal must draw visible pixels on Linux monospace fonts
// across light/dark looks, 100%/110%/125% zoom, desktop 1440 and phone 390, without clipping accented
// capitals (Á É Í Ó Ú Ñ Ü Å) on normal or reversed rows or opening gaps in box-drawing lines (Row 3343).
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test from "node:test"
import { shellFontFaceSpecs, shellFontFiles } from "./fonts.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { terminalLineHeight } from "./room-terminal-theme.js"
import { terminalOsStyles } from "./styles.js"

const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome-stable", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

const styles = shellFontFaceSpecs
  .filter(spec => spec.file === shellFontFiles.bitstreamVeraSansMono)
  .reduce((css, spec) => {
    const font = readFileSync(fileURLToPath(new URL(`../../src/assets/fonts/${spec.file}`, import.meta.url))).toString("base64")
    return css.replaceAll(`url("/assets/fonts/${spec.file}")`, `url("data:${spec.mime};base64,${font}")`)
  }, terminalOsStyles)

type SideResult = {
  readonly cols: number
  readonly rows: number
  readonly fontSize: number
  readonly overflow: string
  readonly normalAccentDiff: number
  readonly normalAccentTotal: number
  readonly inverseAccentDiff: number
  readonly inverseAccentTotal: number
  readonly inverseUnderscoreInk: number
  readonly uDiff: number
  readonly lastRowInk: number
  readonly descenderInk: number
  readonly boxGaps: number
}

type PairResult = {
  readonly fix: SideResult
  readonly base: SideResult
}

test("Row 3343: Terminal underscores render visibly while preserving Á É Í Ó Ú Ñ Ü Å tops (normal and reversed) and box drawing", async t => {
  if (!chromePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") assert.fail("Chrome/Chromium binary is required")
    t.skip("no Chrome binary found")
    return
  }

  const { build } = await import("esbuild")
  const bundled = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL(".", import.meta.url)),
      contents: `
        import { Terminal } from "@xterm/xterm"
        import { FitAddon } from "@xterm/addon-fit"
        import { builtInLook } from "@chariox/terminal-os-model"
        import { paintLook } from "./theme-paint.js"
        import { createRoomTerminalEmulator } from "./room-terminal-emulator-chunk.js"
        import { terminalFontSize, terminalTheme } from "./room-terminal-theme.js"

        let activeFix = null
        let activeBase = null

        function buildLines(rows) {
          const lines = [
            "Á É Í Ó Ú Ñ Ü Å  _a_b_",
            "\\x1b[7mÁ É Í Ó Ú Ñ Ü Å  _a_b_\\x1b[0m",
            "A E I O U N U A  _a_b_",
            "\\x1b[7mA E I O U N U A  _a_b_\\x1b[0m",
            "QA_LINE_3250",
            "QA LINE 3250",
            "┌──┐ gy,; pq",
            "│hi│ gy,; pq",
            "└──┘ gy,; pq",
          ]
          while (lines.length < rows) lines.push("__________")
          return lines.join("\\r\\n")
        }

        function collectMeta(host, cols, rows, fontSize) {
          const hostRect = host.getBoundingClientRect()
          const rowEls = [...host.querySelectorAll(".xterm-rows > div")]
          const row0Style = rowEls[0] ? getComputedStyle(rowEls[0]) : null
          const rowRects = rowEls.map(el => {
            const box = el.getBoundingClientRect()
            return { top: box.top - hostRect.top, bottom: box.bottom - hostRect.top }
          })
          return { cols, rows, fontSize, overflow: row0Style?.overflow ?? "", hostW: hostRect.width, rowRects }
        }

        export async function mount({ lookId, fontOverride, fontSizeOverride }) {
          if (activeFix) { activeFix.dispose(); activeFix = null }
          if (activeBase) { activeBase.dispose(); activeBase = null }
          const root = document.querySelector(".terminal-os")
          paintLook(root, builtInLook(lookId))

          const fixHost = document.getElementById("term-host")
          const baseHost = document.getElementById("ref-host")
          for (const host of [fixHost, baseHost]) {
            host.innerHTML = ""
            host.style.fontFamily = ""
            host.style.fontSize = ""
            if (fontOverride) host.style.setProperty("--font-mono", fontOverride)
            else host.style.removeProperty("--font-mono")
            host.style.fontSize = fontSizeOverride ? (fontSizeOverride + "px") : "var(--ui-text)"
          }

          // Fixed terminal under test (called first so xterm.css is injected before baseline measures cells):
          const emulator = createRoomTerminalEmulator(fixHost, {
            onInput: () => {},
            onResize: () => {},
          })
          activeFix = emulator
          const fitted = emulator.fit()
          emulator.screen.ready()
          await emulator.screen.write(new TextEncoder().encode(buildLines(fitted.rows)))

          // Baseline (main): stock xterm.js at lineHeight: 1 with identical theme, font, and size.
          const refStyle = getComputedStyle(baseHost)
          const refFontSize = terminalFontSize(refStyle)
          const refTerm = new Terminal({
            fontFamily: refStyle.getPropertyValue("--font-mono").trim(),
            fontSize: refFontSize,
            lineHeight: 1,
            theme: terminalTheme(refStyle),
          })
          const refFit = new FitAddon()
          refTerm.loadAddon(refFit)
          refTerm.open(baseHost)
          refFit.fit()
          activeBase = refTerm
          await new Promise(resolve => refTerm.write(buildLines(refTerm.rows), resolve))
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))

          return {
            fix: collectMeta(fixHost, fitted.cols, fitted.rows, refFontSize),
            base: collectMeta(baseHost, refTerm.cols, refTerm.rows, refFontSize),
          }
        }

        export async function inspectSide(pngBase64, meta) {
          const response = await fetch("data:image/png;base64," + pngBase64)
          const bitmap = await createImageBitmap(await response.blob())
          const canvas = new OffscreenCanvas(bitmap.width, bitmap.height)
          const ctx = canvas.getContext("2d")
          ctx.drawImage(bitmap, 0, 0)
          const { data, width, height } = ctx.getImageData(0, 0, bitmap.width, bitmap.height)
          bitmap.close()

          const eff = width / meta.hostW
          const charW = width / meta.cols
          const rbox = i => [Math.round(meta.rowRects[i].top * eff), Math.round(meta.rowRects[i].bottom * eff)]
          const rboxInner = i => [Math.ceil(meta.rowRects[i].top * eff), Math.floor(meta.rowRects[i].bottom * eff)]

          // Sample terminal background color from empty right margin of row 5 ("QA LINE 3250").
          const [y5a, y5b] = rbox(5)
          const sampleX = Math.max(0, width - 8)
          const sampleY = Math.min(height - 1, Math.max(0, Math.floor((y5a + y5b) / 2)))
          const bgOff = (sampleY * width + sampleX) * 4
          const bgR = data[bgOff], bgG = data[bgOff + 1], bgB = data[bgOff + 2]

          // Sample inverse bar background color from the space cell (col 15) between Å and _a_b_ on row 1.
          const [y1a, y1b] = rbox(1)
          const invSampleX = Math.min(width - 1, Math.round(15.5 * charW))
          const invSampleY = Math.min(height - 1, Math.max(0, Math.floor((y1a + y1b) / 2)))
          const invOff = (invSampleY * width + invSampleX) * 4
          const invBgR = data[invOff], invBgG = data[invOff + 1], invBgB = data[invOff + 2]

          const distFrom = (x, y, r, g, b) => {
            if (x < 0 || x >= width || y < 0 || y >= height) return 0
            const o = (y * width + x) * 4
            return Math.abs(data[o] - r) + Math.abs(data[o + 1] - g) + Math.abs(data[o + 2] - b)
          }
          const isInk = (x, y) => distFrom(x, y, bgR, bgG, bgB) > 90
          const isInverseFg = (x, y) => distFrom(x, y, invBgR, invBgG, invBgB) > 90

          const countPred = (pred, x0, x1, y0, y1) => {
            let count = 0
            for (let y = Math.max(0, y0); y < Math.min(height, y1); y += 1) {
              for (let x = Math.max(0, x0); x < Math.min(width, x1); x += 1) {
                if (pred(x, y)) count += 1
              }
            }
            return count
          }

          const sumContrast = (r, g, b, x0, x1, y0, y1) => {
            let total = 0
            for (let y = Math.max(0, y0); y < Math.min(height, y1); y += 1) {
              for (let x = Math.max(0, x0); x < Math.min(width, x1); x += 1) {
                const d = distFrom(x, y, r, g, b)
                if (d > 16) total += d
              }
            }
            return total
          }

          const [y0a, y0b] = rbox(0)
          const [y2a, y2b] = rbox(2)
          const [y3a, y3b] = rbox(3)
          const [y4a, y4b] = rbox(4)
          const [y6a, y6b] = rbox(6)
          const [y7a, y7b] = rbox(7)
          const [y8a, y8b] = rbox(8)
          const [yLa, yLb] = rbox(meta.rowRects.length - 1)

          // Pure diacritic ink above "A E I O U N U A": contrast("Á É Í Ó Ú Ñ Ü Å") - contrast("A E I O U N U A")
          // on both normal (rows 0 vs 2) and reversed (rows 1 vs 3) rows. Contrast-weighted ink is invariant to
          // 0.5px anti-aliasing while dropping sharply if even one scanline of an accent is clipped at the top.
          const xAcc = Math.min(width, Math.round(15 * charW))
          const [y0ia, y0ib] = rboxInner(0)
          const [y1ia, y1ib] = rboxInner(1)
          const [y2ia, y2ib] = rboxInner(2)
          const [y3ia, y3ib] = rboxInner(3)
          const normalAccentTotal = sumContrast(bgR, bgG, bgB, 0, xAcc, y0ia, y0ib)
          const normalPlainTotal = sumContrast(bgR, bgG, bgB, 0, xAcc, y2ia, y2ib)
          const normalAccentDiff = normalAccentTotal - normalPlainTotal
          const inverseAccentTotal = sumContrast(invBgR, invBgG, invBgB, 0, xAcc, y1ia, y1ib)
          const inversePlainTotal = sumContrast(invBgR, invBgG, invBgB, 0, xAcc, y3ia, y3ib)
          const inverseAccentDiff = inverseAccentTotal - inversePlainTotal

          // Reversed-row underscores in "_a_b_" (cols 17..22, bottom 4 scanlines).
          const xInvU0 = Math.round(16.5 * charW)
          const xInvU1 = Math.min(width, Math.round(22.5 * charW))
          const inverseUnderscoreInk = countPred(isInverseFg, xInvU0, xInvU1, Math.max(y1a, y1b - Math.max(3, Math.round(4 * eff))), y1b)

          const xText = Math.min(width, Math.round(140 * eff))
          const d4 = countPred(isInk, 0, xText, y4a, y4b)
          const d5 = countPred(isInk, 0, xText, y5a, y5b)
          const lastRowInk = countPred(isInk, 0, Math.min(width, Math.round(110 * eff)), yLa, yLb)
          const descenderInk = countPred(isInk, Math.round(35 * eff), Math.min(width, Math.round(140 * eff)), y7a, y7b)

          // Box-drawing vertical bar continuity across rows 6 -> 7 -> 8.
          let bestX = 0, bestHits = -1
          for (let x = 0; x < Math.min(width, Math.round(20 * eff)); x += 1) {
            let hits = 0
            for (let y = y7a; y < y7b; y += 1) if (isInk(x, y)) hits += 1
            if (hits > bestHits) { bestHits = hits; bestX = x }
          }
          let boxGaps = 0
          for (let y = Math.floor((y6a + y6b) / 2); y < Math.floor((y8a + y8b) / 2); y += 1) {
            if (!isInk(bestX - 1, y) && !isInk(bestX, y) && !isInk(bestX + 1, y)) boxGaps += 1
          }

          return {
            cols: meta.cols,
            rows: meta.rows,
            fontSize: meta.fontSize,
            overflow: meta.overflow,
            normalAccentDiff,
            normalAccentTotal,
            inverseAccentDiff,
            inverseAccentTotal,
            inverseUnderscoreInk,
            uDiff: d4 - d5,
            lastRowInk,
            descenderInk,
            boxGaps,
          }
        }
      `,
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "termProbe",
    platform: "browser",
    loader: { ".css": "text" },
    define: { "process.env.NODE_ENV": '"production"' },
    logLevel: "silent",
  })

  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  async function runCase(opts: {
    width: number
    height: number
    dpr: number
    isMobile?: boolean
    lookId: "original" | "catppuccin-mocha"
    fontOverride?: string
    fontSizeOverride?: number
  }): Promise<PairResult> {
    const context = await browser.newContext({
      viewport: { width: opts.width, height: opts.height },
      deviceScaleFactor: opts.dpr,
      isMobile: opts.isMobile ?? false,
      hasTouch: opts.isMobile ?? false,
    })
    try {
      const page = await context.newPage()
      const boxW = opts.isMobile ? 350 : 480
      const boxH = 280
      await page.setContent(`<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>
        ${styles}
        ${phoneShellStyles}
        body { margin: 0; }
        .terminal-os { position: relative; width: ${boxW}px; height: ${boxH}px; }
        #term-host, #ref-host { width: ${boxW}px; height: ${boxH}px; position: absolute; left: 0; top: 0; }
        #ref-host { visibility: hidden; }
      </style></head><body><div class="terminal-os"><div id="term-host"></div><div id="ref-host"></div></div></body></html>`)
      await page.addScriptTag({ content: bundled.outputFiles[0]!.text })
      await page.evaluate(async () => {
        await document.fonts.load('14px "Bitstream Vera Sans Mono"')
        await document.fonts.ready
      })
      const meta = await page.evaluate(
        arg => (globalThis as unknown as { termProbe: { mount(a: unknown): Promise<{ fix: Record<string, unknown>; base: Record<string, unknown> }> } }).termProbe.mount(arg),
        { lookId: opts.lookId, fontOverride: opts.fontOverride ?? null, fontSizeOverride: opts.fontSizeOverride ?? null },
      )
      const fixPng = await page.locator("#term-host").screenshot()
      await page.evaluate(() => {
        const f = document.getElementById("term-host")
        const b = document.getElementById("ref-host")
        if (f) f.style.visibility = "hidden"
        if (b) b.style.visibility = "visible"
      })
      const basePng = await page.locator("#ref-host").screenshot()
      const [fix, base] = await Promise.all([
        page.evaluate(
          ([b64, m]) => (globalThis as unknown as { termProbe: { inspectSide(s: string, info: unknown): Promise<SideResult> } }).termProbe.inspectSide(b64 as string, m),
          [fixPng.toString("base64"), meta.fix],
        ),
        page.evaluate(
          ([b64, m]) => (globalThis as unknown as { termProbe: { inspectSide(s: string, info: unknown): Promise<SideResult> } }).termProbe.inspectSide(b64 as string, m),
          [basePng.toString("base64"), meta.base],
        ),
      ])
      return { fix, base }
    } finally {
      await context.close()
    }
  }

  function assertHealthy(tag: string, pair: PairResult, opts: { readonly requireZeroBoxGaps?: boolean; readonly checkPhoneSize?: boolean } = {}) {
    const { fix, base } = pair
    assert.equal(fix.cols, base.cols, `${tag}: cols must stay unchanged (${fix.cols} vs ${base.cols})`)
    assert.ok(fix.rows > 0 && fix.rows <= base.rows && base.rows - fix.rows <= 1, `${tag}: rows must stay within 1 row of baseline (${fix.rows} vs ${base.rows})`)
    assert.equal(fix.overflow, "hidden", `${tag}: row overflow must stay hidden so lines never overlap`)
    if (opts.checkPhoneSize) assert.equal(fix.fontSize, 16, `${tag}: phone computed fontSize stays 16px (Row 1645)`)
    // Accented capitals Á É Í Ó Ú Ñ Ü Å: preserve diacritic ink vs main on both normal and reversed rows
    // (0.5px cell-centering anti-aliasing varies < 1%, whereas 1px top clipping loses ~50–60% of accent ink).
    assert.ok(fix.normalAccentDiff > 0 && fix.normalAccentDiff >= base.normalAccentDiff * 0.98, `${tag}: normal accented tops must not lose pixels vs main (${fix.normalAccentDiff} vs ${base.normalAccentDiff})`)
    assert.ok(fix.normalAccentTotal >= base.normalAccentTotal * 0.98, `${tag}: normal accented glyphs must not lose pixels vs main (${fix.normalAccentTotal} vs ${base.normalAccentTotal})`)
    assert.ok(fix.inverseAccentDiff > 0 && fix.inverseAccentDiff >= base.inverseAccentDiff * 0.98, `${tag}: reversed-row accented tops must not lose pixels vs main (${fix.inverseAccentDiff} vs ${base.inverseAccentDiff})`)
    assert.ok(fix.inverseAccentTotal >= base.inverseAccentTotal * 0.98, `${tag}: reversed-row accented glyphs must not lose pixels vs main (${fix.inverseAccentTotal} vs ${base.inverseAccentTotal})`)
    // Underscores visible on normal row, reversed row, and last row; descenders intact.
    assert.ok(fix.uDiff > 0, `${tag}: underscore pixels in QA_LINE_3250 must be drawn (uDiff=${fix.uDiff})`)
    assert.ok(fix.inverseUnderscoreInk > 0, `${tag}: underscores on reversed row must stay visible (inverseUnderscoreInk=${fix.inverseUnderscoreInk})`)
    assert.ok(fix.lastRowInk > 0, `${tag}: underscores on the last row must stay visible (lastRowInk=${fix.lastRowInk})`)
    assert.ok(fix.descenderInk > 0, `${tag}: low glyphs (g, y, comma) must stay visible (descenderInk=${fix.descenderInk})`)
    assert.ok(fix.boxGaps <= base.boxGaps, `${tag}: box-drawing must not open gaps beyond main (fix=${fix.boxGaps} vs main=${base.boxGaps})`)
    if (opts.requireZeroBoxGaps) assert.equal(fix.boxGaps, 0, `${tag}: box-drawing lines must have no vertical gaps (boxGaps=${fix.boxGaps})`)
  }

  // 1. System fixed-width font (--font-mono as shipped: DejaVu Sans Mono on Ubuntu, Noto Mono on Debian, SFMono on macOS)
  //    at desktop 1440 light & dark across 100%, 110%, and 125% zoom:
  for (const lookId of ["original", "catppuccin-mocha"] as const) {
    for (const dpr of [1, 1.1, 1.25]) {
      const pair = await runCase({ width: 1440, height: 900, dpr, lookId })
      assertHealthy(`system-mono desktop ${lookId} dpr=${dpr}`, pair, { requireZeroBoxGaps: dpr === 1 })
    }
  }

  // 2. Deterministic bundled Bitstream Vera Sans Mono (same 14px @ 1x metrics as Linux DejaVu Sans Mono)
  //    at desktop 1440 light & dark, 100% and 125% zoom:
  for (const lookId of ["original", "catppuccin-mocha"] as const) {
    for (const dpr of [1, 1.25]) {
      const pair = await runCase({
        width: 1440,
        height: 900,
        dpr,
        lookId,
        fontOverride: '"Bitstream Vera Sans Mono", monospace',
        fontSizeOverride: 14,
      })
      assertHealthy(`BVSM 14px ${lookId} dpr=${dpr}`, pair, { requireZeroBoxGaps: true })
    }
  }

  // 3. Phone viewport (390x844, Row 1645 16px) light & dark at 100% and 125%:
  for (const lookId of ["original", "catppuccin-mocha"] as const) {
    for (const dpr of [1, 1.25]) {
      const pair = await runCase({ width: 390, height: 844, dpr, isMobile: true, lookId })
      assertHealthy(`system-mono phone ${lookId} dpr=${dpr}`, pair, { checkPhoneSize: true, requireZeroBoxGaps: dpr === 1 })
    }
  }

  // 4. Mac-like font sizes (12px, 13px) at 100% and 125%:
  for (const fontSizeOverride of [12, 13]) {
    for (const dpr of [1, 1.25]) {
      const pair = await runCase({
        width: 1440,
        height: 900,
        dpr,
        lookId: "original",
        fontOverride: '"Bitstream Vera Sans Mono", monospace',
        fontSizeOverride,
      })
      assertHealthy(`BVSM ${fontSizeOverride}px dpr=${dpr}`, pair, { requireZeroBoxGaps: dpr === 1 })
    }
  }
})

test("Row 3343 terminalLineHeight only grows cell height when underscore overflows the cell box", () => {
  // Linux DejaVu / Bitstream Vera Sans Mono at 14px @ 1x: cellHeight=16, fAsc=13, fDesc=3, uDesc=4 -> 1px overshoot -> 17.01/16.
  const lh14 = terminalLineHeight(16, 1, { fontBoundingBoxAscent: 13, fontBoundingBoxDescent: 3, actualBoundingBoxDescent: 4 })
  assert.equal(Math.floor(16 * lh14), 17)
  // Phone 16px @ 1x (Row 1645): underscore fits inside 19px cell -> unchanged (1).
  assert.equal(
    terminalLineHeight(19, 1, { fontBoundingBoxAscent: 15, fontBoundingBoxDescent: 4, actualBoundingBoxDescent: 4 }),
    1,
  )
  // Non-clipping fonts (Liberation Mono, Noto Mono, SFMono): unchanged (1).
  assert.equal(
    terminalLineHeight(16, 1, { fontBoundingBoxAscent: 13, fontBoundingBoxDescent: 3, actualBoundingBoxDescent: 2 }),
    1,
  )
  // 14px @ 110% DejaVu (deviceCell ~18.03, fAsc=14, fDesc=4, uDesc=4): fits cleanly -> unchanged (1).
  assert.equal(
    terminalLineHeight(16.391, 1.1, { fontBoundingBoxAscent: 14, fontBoundingBoxDescent: 4, actualBoundingBoxDescent: 4 }),
    1,
  )
  // 14px @ 125% DejaVu (deviceCell=20, fAsc=15, fDesc=5, uDesc=5): fits cleanly -> unchanged (1).
  assert.equal(
    terminalLineHeight(16, 1.25, { fontBoundingBoxAscent: 15, fontBoundingBoxDescent: 5, actualBoundingBoxDescent: 5 }),
    1,
  )
  // Real physical-pixel overshoot at non-1x zoom grows cell height cleanly.
  const lhZoom = terminalLineHeight(21, 1.25, { fontBoundingBoxAscent: 21, fontBoundingBoxDescent: 5, actualBoundingBoxDescent: 7 })
  assert.equal(Math.floor(Math.round(21 * 1.25) * lhZoom), Math.round(21 * 1.25) + 2)
  // Missing/invalid canvas metrics (e.g. jsdom) never change lineHeight.
  assert.equal(
    terminalLineHeight(16, 1, { fontBoundingBoxAscent: Number.NaN, fontBoundingBoxDescent: 3, actualBoundingBoxDescent: 4 }),
    1,
  )
  assert.equal(
    terminalLineHeight(0, 1, { fontBoundingBoxAscent: 13, fontBoundingBoxDescent: 3, actualBoundingBoxDescent: 4 }),
    1,
  )
})
