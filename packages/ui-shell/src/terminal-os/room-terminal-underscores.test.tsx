// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Measured in a real browser: underscores in the Terminal must draw visible pixels on Linux monospace fonts
// across light/dark looks, 100%/110%/125% zoom, desktop 1440 and phone 390, without overlapping rows or
// changing the terminal's cols/rows count (Row 3343).
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { fileURLToPath } from "node:url"
import test from "node:test"
import { shellFontFaceSpecs, shellFontFiles } from "./fonts.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { terminalRowLineHeight } from "./room-terminal-theme.js"
import { terminalOsStyles } from "./styles.js"

const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome-stable", "/usr/bin/google-chrome", "/usr/bin/chromium"]
  .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))

const styles = shellFontFaceSpecs
  .filter(spec => spec.file === shellFontFiles.bitstreamVeraSansMono)
  .reduce((css, spec) => {
    const font = readFileSync(fileURLToPath(new URL(`../../src/assets/fonts/${spec.file}`, import.meta.url))).toString("base64")
    return css.replaceAll(`url("/assets/fonts/${spec.file}")`, `url("data:${spec.mime};base64,${font}")`)
  }, terminalOsStyles)

type MeasureResult = {
  readonly cols: number
  readonly rows: number
  readonly baselineCols: number
  readonly baselineRows: number
  readonly fontSize: number
  readonly overflow: string
  readonly uDiff: number
  readonly aboveBgInk: number
  readonly lastRowInk: number
  readonly descenderInk: number
  readonly boxGaps: number
  readonly rowLhApplied: boolean
}

test("Row 3343: Terminal underscores render visible pixels on Linux monospace across themes, zooms, and viewports without changing cols/rows", async t => {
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
        import { terminalFontSize } from "./room-terminal-theme.js"

        let active = null

        export async function mount({ lookId, fontOverride, fontSizeOverride }) {
          if (active) { active.dispose(); active = null }
          const root = document.querySelector(".terminal-os")
          paintLook(root, builtInLook(lookId))
          const host = document.getElementById("term-host")
          host.innerHTML = ""
          host.style.fontFamily = ""
          host.style.fontSize = ""
          if (fontOverride) host.style.setProperty("--font-mono", fontOverride)
          else host.style.removeProperty("--font-mono")
          if (fontSizeOverride) host.style.fontSize = fontSizeOverride + "px"
          else host.style.fontSize = "var(--ui-text)"

          // Measure unadjusted baseline cols/rows from stock xterm.js in an identical sibling box.
          const refHost = document.getElementById("ref-host")
          refHost.innerHTML = ""
          refHost.style.fontSize = host.style.fontSize
          if (fontOverride) refHost.style.setProperty("--font-mono", fontOverride)
          else refHost.style.removeProperty("--font-mono")
          const refStyle = getComputedStyle(refHost)
          const refFontSize = terminalFontSize(refStyle)
          const refTerm = new Terminal({
            fontFamily: refStyle.getPropertyValue("--font-mono").trim(),
            fontSize: refFontSize,
          })
          const refFit = new FitAddon()
          refTerm.loadAddon(refFit)
          refTerm.open(refHost)
          refFit.fit()
          const baselineCols = refTerm.cols
          const baselineRows = refTerm.rows
          refTerm.dispose()

          const emulator = createRoomTerminalEmulator(host, {
            onInput: () => {},
            onResize: () => {},
          })
          active = emulator
          const fitted = emulator.fit()
          emulator.screen.ready()
          const rows = fitted.rows
          const lines = [
            "QA_LINE_3250",
            "QA LINE 3250",
            "__________",
            "\\x1b[7mINVERSE_ROW_BG\\x1b[0m",
            "┌──┐ gy,; pq",
            "│hi│ gy,; pq",
            "└──┘ gy,; pq",
          ]
          while (lines.length < rows) lines.push("__________")
          const payload = new TextEncoder().encode(lines.join("\\r\\n"))
          await emulator.screen.write(payload)
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))

          const hostRect = host.getBoundingClientRect()
          const rowEls = [...host.querySelectorAll(".xterm-rows > div")]
          const row0Style = rowEls[0] ? getComputedStyle(rowEls[0]) : null
          const rowRects = rowEls.map(el => {
            const box = el.getBoundingClientRect()
            return { top: box.top - hostRect.top, bottom: box.bottom - hostRect.top }
          })
          const bgStyle = getComputedStyle(host).getPropertyValue("--pane-terminal-surface").trim()
          const fgStyle = getComputedStyle(host).getPropertyValue("--ink").trim()
          return {
            cols: fitted.cols,
            rows: fitted.rows,
            baselineCols,
            baselineRows,
            fontSize: refFontSize,
            overflow: row0Style?.overflow ?? "",
            hostW: hostRect.width,
            rowRects,
            bgStyle,
            fgStyle,
            rowLhApplied: host.hasAttribute("data-chariox-terminal-row-lh"),
          }
        }

        export async function inspectPixels(pngBase64, meta) {
          const response = await fetch("data:image/png;base64," + pngBase64)
          const bitmap = await createImageBitmap(await response.blob())
          const canvas = new OffscreenCanvas(bitmap.width, bitmap.height)
          const ctx = canvas.getContext("2d")
          ctx.drawImage(bitmap, 0, 0)
          const { data, width, height } = ctx.getImageData(0, 0, bitmap.width, bitmap.height)
          bitmap.close()

          // Sample background color from the far right margin of row 1 (empty space).
          const eff = width / meta.hostW
          const rbox = i => [Math.round(meta.rowRects[i].top * eff), Math.round(meta.rowRects[i].bottom * eff)]
          const [y1a, y1b] = rbox(1)
          const sampleX = Math.max(0, width - 8)
          const sampleY = Math.min(height - 1, Math.max(0, Math.floor((y1a + y1b) / 2)))
          const bgOff = (sampleY * width + sampleX) * 4
          const bgR = data[bgOff], bgG = data[bgOff + 1], bgB = data[bgOff + 2]

          const isInk = (x, y) => {
            if (x < 0 || x >= width || y < 0 || y >= height) return false
            const o = (y * width + x) * 4
            const dist = Math.abs(data[o] - bgR) + Math.abs(data[o + 1] - bgG) + Math.abs(data[o + 2] - bgB)
            return dist > 90
          }
          const countInk = (x0, x1, y0, y1) => {
            let count = 0
            for (let y = Math.max(0, y0); y < Math.min(height, y1); y += 1) {
              for (let x = Math.max(0, x0); x < Math.min(width, x1); x += 1) {
                if (isInk(x, y)) count += 1
              }
            }
            return count
          }

          const xText = Math.min(width, Math.round(160 * eff))
          const [y0a, y0b] = rbox(0)
          const [y2a, y2b] = rbox(2)
          const [y4a, y4b] = rbox(4)
          const [y5a, y5b] = rbox(5)
          const [y6a, y6b] = rbox(6)
          const [yLa, yLb] = rbox(meta.rowRects.length - 1)

          const d0 = countInk(0, xText, y0a, y0b)
          const d1 = countInk(0, xText, y1a, y1b)
          const aboveBgInk = countInk(0, Math.min(width, Math.round(110 * eff)), y2a, y2b)
          const lastRowInk = countInk(0, Math.min(width, Math.round(110 * eff)), yLa, yLb)
          // Descenders "gy,; pq" sit after the 5-char box prefix on row 5
          const descenderInk = countInk(Math.round(35 * eff), Math.min(width, Math.round(140 * eff)), y5a, y5b)

          // Box-drawing vertical bar continuity across rows 4 -> 5 -> 6
          let bestX = 0, bestHits = -1
          for (let x = 0; x < Math.min(width, Math.round(20 * eff)); x += 1) {
            let hits = 0
            for (let y = y5a; y < y5b; y += 1) if (isInk(x, y)) hits += 1
            if (hits > bestHits) { bestHits = hits; bestX = x }
          }
          let boxGaps = 0
          for (let y = Math.floor((y4a + y4b) / 2); y < Math.floor((y6a + y6b) / 2); y += 1) {
            if (!isInk(bestX - 1, y) && !isInk(bestX, y) && !isInk(bestX + 1, y)) boxGaps += 1
          }

          return {
            cols: meta.cols,
            rows: meta.rows,
            baselineCols: meta.baselineCols,
            baselineRows: meta.baselineRows,
            fontSize: meta.fontSize,
            overflow: meta.overflow,
            uDiff: d0 - d1,
            aboveBgInk,
            lastRowInk,
            descenderInk,
            boxGaps,
            rowLhApplied: meta.rowLhApplied,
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
  }): Promise<MeasureResult> {
    const context = await browser.newContext({
      viewport: { width: opts.width, height: opts.height },
      deviceScaleFactor: opts.dpr,
      isMobile: opts.isMobile ?? false,
      hasTouch: opts.isMobile ?? false,
    })
    try {
      const page = await context.newPage()
      const boxW = opts.isMobile ? 350 : 480
      const boxH = 220
      await page.setContent(`<!doctype html><html><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>
        ${styles}
        ${phoneShellStyles}
        body { margin: 0; }
        #term-host, #ref-host { width: ${boxW}px; height: ${boxH}px; position: relative; }
        #ref-host { visibility: hidden; position: absolute; left: -9999px; top: 0; }
      </style></head><body><div class="terminal-os"><div id="term-host"></div><div id="ref-host"></div></div></body></html>`)
      await page.addScriptTag({ content: bundled.outputFiles[0]!.text })
      await page.evaluate(() => document.fonts.ready)
      const meta = await page.evaluate(
        arg => (globalThis as unknown as { termProbe: { mount(a: unknown): Promise<Record<string, unknown>> } }).termProbe.mount(arg),
        { lookId: opts.lookId, fontOverride: opts.fontOverride ?? null, fontSizeOverride: opts.fontSizeOverride ?? null },
      )
      const png = await page.locator("#term-host").screenshot()
      return await page.evaluate(
        ([b64, m]) => (globalThis as unknown as { termProbe: { inspectPixels(s: string, info: unknown): Promise<MeasureResult> } }).termProbe.inspectPixels(b64 as string, m),
        [png.toString("base64"), meta],
      )
    } finally {
      await context.close()
    }
  }

  // 1. Deterministic Bitstream Vera Sans Mono (same glyph metrics as Linux DejaVu Sans Mono at 14px)
  //    at desktop 1440 light & dark, 100%, 110%, and 125% scale:
  for (const lookId of ["original", "catppuccin-mocha"] as const) {
    for (const dpr of [1, 1.1, 1.25]) {
      const r = await runCase({
        width: 1440,
        height: 900,
        dpr,
        lookId,
        fontOverride: '"Bitstream Vera Sans Mono", monospace',
        fontSizeOverride: 14,
      })
      const tag = `BVSM 14px ${lookId} dpr=${dpr}`
      assert.equal(r.cols, r.baselineCols, `${tag}: cols must stay unchanged (${r.cols} vs ${r.baselineCols})`)
      assert.equal(r.rows, r.baselineRows, `${tag}: rows must stay unchanged (${r.rows} vs ${r.baselineRows})`)
      assert.equal(r.overflow, "hidden", `${tag}: row overflow must stay hidden so lines never overlap`)
      assert.ok(r.uDiff > 0, `${tag}: underscore pixels in QA_LINE_3250 must be drawn (uDiff=${r.uDiff})`)
      assert.ok(r.aboveBgInk > 0, `${tag}: underscores above an inverse-background row must stay visible (aboveBgInk=${r.aboveBgInk})`)
      assert.ok(r.lastRowInk > 0, `${tag}: underscores on the last row must stay visible (lastRowInk=${r.lastRowInk})`)
      assert.ok(r.descenderInk > 0, `${tag}: low glyphs (g, y, comma) must stay visible (descenderInk=${r.descenderInk})`)
      if (dpr === 1) assert.equal(r.boxGaps, 0, `${tag}: box-drawing lines must have no vertical gaps (boxGaps=${r.boxGaps})`)
    }
  }

  // 2. System's own fixed-width font (--font-mono as shipped, resolving to Linux system monospace)
  //    at desktop 1440 (light & dark, 100% & 125%) AND phone 390 (Row 1645 16px unchanged):
  for (const lookId of ["original", "catppuccin-mocha"] as const) {
    for (const dpr of [1, 1.25]) {
      const r = await runCase({ width: 1440, height: 900, dpr, lookId })
      const tag = `system-mono desktop ${lookId} dpr=${dpr}`
      assert.equal(r.cols, r.baselineCols, `${tag}: cols unchanged`)
      assert.equal(r.rows, r.baselineRows, `${tag}: rows unchanged`)
      assert.ok(r.uDiff > 0, `${tag}: underscore pixels drawn (uDiff=${r.uDiff})`)
      assert.ok(r.aboveBgInk > 0, `${tag}: underscores above solid row visible (aboveBgInk=${r.aboveBgInk})`)
      assert.ok(r.lastRowInk > 0, `${tag}: underscores on last row visible (lastRowInk=${r.lastRowInk})`)
      assert.ok(r.descenderInk > 0, `${tag}: descenders visible`)
      if (dpr === 1) assert.equal(r.boxGaps, 0, `${tag}: box-drawing continuous`)
    }
  }

  // 3. Phone viewport (390x844, Row 1645 16px) light & dark at 100% and 125%:
  for (const lookId of ["original", "catppuccin-mocha"] as const) {
    for (const dpr of [1, 1.25]) {
      const r = await runCase({ width: 390, height: 844, dpr, isMobile: true, lookId })
      const tag = `system-mono phone ${lookId} dpr=${dpr}`
      assert.equal(r.fontSize, 16, `${tag}: phone computed fontSize stays 16px (Row 1645)`)
      assert.equal(r.cols, r.baselineCols, `${tag}: phone cols unchanged`)
      assert.equal(r.rows, r.baselineRows, `${tag}: phone rows unchanged`)
      assert.ok(r.uDiff > 0, `${tag}: phone underscore pixels drawn (uDiff=${r.uDiff})`)
      assert.ok(r.aboveBgInk > 0, `${tag}: phone underscores above solid row visible (aboveBgInk=${r.aboveBgInk})`)
      assert.ok(r.lastRowInk > 0, `${tag}: phone underscores on last row visible (lastRowInk=${r.lastRowInk})`)
    }
  }

  // 4. Mac-like font sizes (12px, 13px) at 100% and 125% scale stay visible with unchanged cols/rows:
  for (const fontSizeOverride of [12, 13]) {
    for (const dpr of [1, 1.25]) {
      const r = await runCase({
        width: 1440,
        height: 900,
        dpr,
        lookId: "original",
        fontOverride: '"Bitstream Vera Sans Mono", monospace',
        fontSizeOverride,
      })
      const tag = `BVSM ${fontSizeOverride}px dpr=${dpr}`
      assert.equal(r.cols, r.baselineCols, `${tag}: cols unchanged`)
      assert.equal(r.rows, r.baselineRows, `${tag}: rows unchanged`)
      assert.ok(r.uDiff > 0, `${tag}: underscore pixels drawn (uDiff=${r.uDiff})`)
      assert.ok(r.aboveBgInk > 0, `${tag}: underscores above solid row visible (aboveBgInk=${r.aboveBgInk})`)
      assert.ok(r.lastRowInk > 0, `${tag}: underscores on last row visible (lastRowInk=${r.lastRowInk})`)
    }
  }
})

test("Row 3343 terminalRowLineHeight only shifts when underscore overflows the cell box", () => {
  // Linux DejaVu / Bitstream Vera Sans Mono at 14px @ 1x: cellHeight=16, fAsc=13, fDesc=3, uDesc=4 -> 1px overshoot -> line-height 14px.
  assert.equal(
    terminalRowLineHeight(16, 1, { fontBoundingBoxAscent: 13, fontBoundingBoxDescent: 3, actualBoundingBoxDescent: 4 }),
    14,
  )
  // Phone 16px @ 1x (Row 1645): underscore fits flush inside integer 19px cell -> no override.
  assert.equal(
    terminalRowLineHeight(19, 1, { fontBoundingBoxAscent: 15, fontBoundingBoxDescent: 4, actualBoundingBoxDescent: 4 }),
    null,
  )
  // Non-clipping fonts (Liberation Mono, Noto Mono, SFMono): underscore well above cell bottom -> no override.
  assert.equal(
    terminalRowLineHeight(16, 1, { fontBoundingBoxAscent: 13, fontBoundingBoxDescent: 3, actualBoundingBoxDescent: 2 }),
    null,
  )
  // Negative fractional rounding noise (14px @ 110%, deviceCell=17.9928 < 18) must NOT shift, keeping box-drawing lines seamless.
  assert.equal(
    terminalRowLineHeight(16.3571, 1.1, {
      fontBoundingBoxAscent: 14,
      fontBoundingBoxDescent: 4,
      actualBoundingBoxDescent: 4,
    }),
    null,
  )
  // Positive fractional drift (deviceCell=18.0231 > 18) with flush underscore shifts by half a device pixel so row 2 does not clip.
  const shiftedFlush = terminalRowLineHeight(16.3846, 1.1, {
    fontBoundingBoxAscent: 14,
    fontBoundingBoxDescent: 4,
    actualBoundingBoxDescent: 4,
  })
  assert.ok(shiftedFlush !== null && shiftedFlush < 16.3846 && shiftedFlush > 15.0, `expected flush-drift shift, got ${shiftedFlush}`)
  // Real physical-pixel overshoot at non-1x zoom shifts cleanly.
  const shiftedZoom = terminalRowLineHeight(21, 1.25, {
    fontBoundingBoxAscent: 21,
    fontBoundingBoxDescent: 5,
    actualBoundingBoxDescent: 7,
  })
  assert.ok(shiftedZoom !== null && shiftedZoom < 21 && shiftedZoom >= 17, `expected zoom overshoot shift, got ${shiftedZoom}`)
  // Missing/invalid canvas metrics (e.g. jsdom) never produce an override.
  assert.equal(
    terminalRowLineHeight(16, 1, { fontBoundingBoxAscent: Number.NaN, fontBoundingBoxDescent: 3, actualBoundingBoxDescent: 4 }),
    null,
  )
  assert.equal(
    terminalRowLineHeight(0, 1, { fontBoundingBoxAscent: 13, fontBoundingBoxDescent: 3, actualBoundingBoxDescent: 4 }),
    null,
  )
})
