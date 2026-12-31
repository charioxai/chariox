// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2925: note tiles in the prompt bar are wider (up to ~180px, 2 lines, same height as file/image tiles),
// on phone the remove button keeps a 44x44 touch area with only the small x drawn and no overlap over the words,
// and two lines of phone text with descenders (gjpqy) and German/Spanish accents never clip at 390 or 320 wide (light/dark).
import assert from "node:assert/strict"
import { existsSync, mkdirSync, readFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { createRequire } from "node:module"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "../dist/terminal-os/styles.js"
import { prototypeStyles } from "../dist/terminal-os/prototype-styles.js"
import { promptBarStyles } from "../dist/terminal-os/prompt-bar-styles.js"
import { phonePromptStyles } from "../dist/terminal-os/phone-prompt-styles.js"
import { phoneTypeStyles } from "../dist/terminal-os/phone-type-styles.js"
import { shellFontFaceSpecs, shellFontFaces } from "../dist/terminal-os/fonts.js"

const require = createRequire(import.meta.url)
const { build } = require(require.resolve("esbuild", { paths: [join(import.meta.dirname, "../../../apps/ui"), join(import.meta.dirname, "../../..")] }))
const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", "/opt/google/chrome/chrome", chromium.executablePath()].find(p => p && existsSync(p))
const fontDir = join(import.meta.dirname, "../src/assets/fonts")
const fontFiles = new Map(shellFontFaceSpecs.map(asset => [asset.file, { ...asset, path: join(fontDir, asset.file) }]))

async function renderBundle() {
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { renderToStaticMarkup } from "react-dom/server.browser"
        import { noteFile, noteMime } from "@chariox/terminal-domain"
        import { PromptAttachmentTilesView } from "./prompt-attachment-tiles-view.js"
        import { paintTheme } from "./theme-paint.js"
        const n1 = noteFile({ quote: "US defends attack on Cuba", comment: "Check covering gjpqy and gjpqy", source: { kind: "kernel_browser", url: "https://www.bbc.com/news" } })
        const n2 = noteFile({ quote: "German headline", comment: "Überprüfung gängiger Übergänge ÄÖÜßgjpqy", source: { kind: "kernel_browser", url: "https://example.de" } })
        const n3 = noteFile({ quote: "Spanish headline", comment: "ÁÉÍÓÚÑ página rápida y pequeña çgjpqy", source: { kind: "kernel_browser", url: "https://elpais.com" } })
        export const html = renderToStaticMarkup(createElement(PromptAttachmentTilesView, {
          attachments: [
            { url: "blob:n1", mime: noteMime, filename: n1.name },
            { url: "blob:n2", mime: noteMime, filename: n2.name },
            { url: "blob:n3", mime: noteMime, filename: n3.name },
            { url: "blob:f1", mime: "application/pdf", filename: "report.pdf" },
          ],
          onRemove: () => {},
          onEdit: () => {},
        }))
        export { paintTheme }
      `,
      resolveDir: join(import.meta.dirname, "../dist/terminal-os"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "tiles",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"' },
  })
  return bundle.outputFiles[0].text
}

test("Row 2925: note tiles fit 2 lines without descender/accent clipping on phone (390 & 320, light & dark) and keep 56px height", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
  assert.ok(executablePath)
  const script = await renderBundle()
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage", "--no-sandbox"] })
  t.after(() => browser.close())
  const shotDir = process.env.NOTE_TILE_SHOT_DIR || ""
  if (shotDir) mkdirSync(shotDir, { recursive: true })

  const measureAt = async (width, height, themeId, tag) => {
    const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 2 })
    t.after(() => context.close())
    const page = await context.newPage()
    await page.route("http://127.0.0.1:4199/**", route => {
      const url = new URL(route.request().url())
      const match = url.pathname.match(/\/assets\/fonts\/(.+)$/)
      if (match && fontFiles.has(match[1])) {
        const asset = fontFiles.get(match[1])
        return route.fulfill({ contentType: asset.mime, body: readFileSync(asset.path) })
      }
      if (url.pathname === "/") {
        return route.fulfill({
          contentType: "text/html; charset=utf-8",
          body: `<!doctype html><html><head><style>${shellFontFaces}\n${terminalOsStyles}\n${prototypeStyles}\n${promptBarStyles}\n${phonePromptStyles}\n${phoneTypeStyles}</style></head><body><div class="terminal-os" id="host"><div class="shell variant-a"><div class="prompt-bar"><div class="prompt-box" id="box"></div></div></div></div></body></html>`,
        })
      }
      return route.abort()
    })
    await page.goto("http://127.0.0.1:4199/")
    await page.addScriptTag({ content: script })
    await page.evaluate(id => {
      const host = document.getElementById("host")
      globalThis.tiles.paintTheme(host, id)
      document.getElementById("box").innerHTML = globalThis.tiles.html
    }, themeId)
    await page.evaluate(() => document.fonts.ready)

    if (shotDir) {
      await page.locator("#box").screenshot({ path: join(shotDir, `${tag}.png`) })
      const esTile = page.locator('[data-attachment-tile][data-kind="note"]').nth(2)
      await esTile.scrollIntoViewIfNeeded()
      await esTile.screenshot({ path: join(shotDir, `${tag}-es.png`) })
      await page.locator('[data-attachment-tile][data-kind="note"]').first().scrollIntoViewIfNeeded()
    }

    const metrics = await page.evaluate(() => {
      const tiles = [...document.querySelectorAll("[data-attachment-tile]")]
      return tiles.map((tile, index) => {
        const kind = tile.getAttribute("data-kind")
        const rect = tile.getBoundingClientRect()
        const tileCs = getComputedStyle(tile)
        const glyphEl = tile.querySelector(".prompt-file-glyph")
        const glyph = glyphEl?.getBoundingClientRect()
        const nameEl = tile.querySelector(".prompt-file-name")
        const nameRect = nameEl?.getBoundingClientRect()
        const nameCs = nameEl ? getComputedStyle(nameEl) : null
        const remEl = tile.querySelector(".prompt-file-remove")
        const remRect = remEl?.getBoundingClientRect()
        const remCs = remEl ? getComputedStyle(remEl) : null
        const iconRect = remEl?.querySelector(".icon")?.getBoundingClientRect()
        let lineRects = []
        if (nameEl?.firstChild?.nodeType === 3) {
          const r = document.createRange()
          r.selectNodeContents(nameEl.firstChild)
          lineRects = [...r.getClientRects()].map(b => ({ top: b.top, bottom: b.bottom, height: b.height }))
        }
        return {
          index,
          kind,
          bg: tileCs.backgroundColor,
          color: tileCs.color,
          width: Math.round(rect.width),
          height: Math.round(rect.height),
          top: rect.top,
          bottom: rect.bottom,
          glyph: glyph ? { top: glyph.top, bottom: glyph.bottom, height: glyph.height } : null,
          name: nameRect ? {
            text: nameEl.textContent?.trim(),
            width: Math.round(nameRect.width),
            height: nameRect.height,
            clientHeight: nameEl.clientHeight,
            scrollHeight: nameEl.scrollHeight,
            top: nameRect.top,
            bottom: nameRect.bottom,
            right: nameRect.right,
            whiteSpace: nameCs.whiteSpace,
            fontSize: Number.parseFloat(nameCs.fontSize),
            lineHeight: Number.parseFloat(nameCs.lineHeight),
            lineRects,
          } : null,
          remove: remRect ? {
            width: Math.round(remRect.width),
            height: Math.round(remRect.height),
            left: remRect.left,
            borderTopWidth: remCs.borderTopWidth,
            borderRightWidth: remCs.borderRightWidth,
            borderLeftWidth: remCs.borderLeftWidth,
            backgroundColor: remCs.backgroundColor,
            opacity: remCs.opacity,
          } : null,
          icon: iconRect ? { width: Math.round(iconRect.width), height: Math.round(iconRect.height) } : null,
        }
      })
    })

    // Pixel check on every note tile at 2x DPR: verify line 2's descender ink is painted and NOT cut on the bottom clip edge.
    const noteEls = page.locator('[data-attachment-tile][data-kind="note"]')
    const noteCount = await noteEls.count()
    const pixelChecks = []
    for (let i = 0; i < noteCount; i++) {
      const buf = await noteEls.nth(i).screenshot()
      const tileMetric = metrics[i]
      const check = await page.evaluate(async ({ b64, metric }) => {
        const bytes = Uint8Array.from(atob(b64), c => c.charCodeAt(0))
        const bmp = await createImageBitmap(new Blob([bytes], { type: "image/png" }))
        const canvas = new OffscreenCanvas(bmp.width, bmp.height)
        const ctx = canvas.getContext("2d")
        ctx.drawImage(bmp, 0, 0)
        const { data, width: w, height: h } = ctx.getImageData(0, 0, bmp.width, bmp.height)
        const dpr = 2
        // Sample clean tile background inside the right-hand empty strip above/below the X icon
        const bgX = Math.max(0, Math.min(w - 6, Math.round((metric.width - 6) * dpr)))
        const bgY = Math.min(h - 6, 8)
        const bgIdx = (bgY * w + bgX) * 4
        const bg = [data[bgIdx], data[bgIdx + 1], data[bgIdx + 2]]
        const isInk = (x, y) => {
          const idx = (y * w + x) * 4
          return Math.max(Math.abs(data[idx] - bg[0]), Math.abs(data[idx + 1] - bg[1]), Math.abs(data[idx + 2] - bg[2])) > 26
        }
        const xStart = Math.max(4, Math.round((metric.name.right - metric.top * 0 - metric.name.width) * 0) + 12)
        const xEnd = Math.min(w - 6, Math.round((metric.name.right - metric.top * 0) * 0) + Math.round((metric.name.width + 10) * dpr))
        const nameTopPx = Math.max(0, Math.floor((metric.name.top - metric.top) * dpr))
        const nameBottomPx = Math.min(h - 3, Math.ceil((metric.name.bottom - metric.top) * dpr))
        const clipRowY = Math.min(h - 3, nameBottomPx - 1)
        let clipRowInk = 0
        let totalTextInk = 0
        let lowestInkY = -1
        for (let y = nameTopPx; y <= clipRowY; y++) {
          let rowInk = 0
          for (let x = xStart; x < xEnd; x++) {
            if (isInk(x, y)) rowInk++
          }
          if (rowInk > 0) {
            totalTextInk += rowInk
            lowestInkY = y
          }
          if (y === clipRowY) clipRowInk = rowInk
        }
        return { w, h, nameTopPx, nameBottomPx, clipRowY, clipRowInk, lowestInkY, clearancePx: clipRowY - lowestInkY, totalTextInk }
      }, { b64: buf.toString("base64"), metric: tileMetric })
      pixelChecks.push(check)
    }

    return { metrics, pixelChecks }
  }

  // Desktop 1440x900 light
  const wide = await measureAt(1440, 900, "original", "wide-1440-light")
  assert.equal(wide.metrics.length, 4)
  const wFile = wide.metrics[3]
  assert.equal(wFile.kind, "file")
  assert.ok(wFile.width >= 54 && wFile.width <= 58, `desktop file tile stays square ~56px, got ${wFile.width}`)
  assert.ok(wFile.height >= 54 && wFile.height <= 58, `desktop file tile height ~56px, got ${wFile.height}`)
  for (let i = 0; i < 3; i++) {
    const n = wide.metrics[i]
    const px = wide.pixelChecks[i]
    assert.equal(n.kind, "note")
    assert.ok(n.width >= 110 && n.width <= 182, `desktop note tile must be wider up to ~180px, got ${n.width}`)
    assert.equal(n.height, wFile.height, `desktop note tile height (${n.height}) must match file tile (${wFile.height})`)
    assert.notEqual(n.name.whiteSpace, "nowrap", "desktop note label must wrap up to 2 lines")
    assert.ok(n.name.lineHeight >= n.name.fontSize * 1.2, `desktop line-height (${n.name.lineHeight}px) must exceed font-size (${n.name.fontSize}px) by >=1.2x`)
    assert.ok(n.name.bottom <= n.bottom - 1, `desktop note label bottom (${n.name.bottom}) must fit inside tile inner bottom (${n.bottom - 1})`)
    assert.ok(n.name.top >= n.glyph.bottom - 0.5, `desktop note label top (${n.name.top}) must sit below NOTE pill (${n.glyph.bottom})`)
    assert.equal(px.clipRowInk, 0, `desktop[${i}] (${n.name.text}): bottom clip row y=${px.clipRowY} has ${px.clipRowInk} ink pixels (${JSON.stringify(px)})`)
  }

  // Phone 390x844 and 320x568, light (original) and dark (catppuccin-mocha)
  for (const [width, height] of [[390, 844], [320, 568]]) {
    for (const [themeId, mode] of [["original", "light"], ["catppuccin-mocha", "dark"]]) {
      const tag = `phone-${width}-${mode}`
      const { metrics, pixelChecks } = await measureAt(width, height, themeId, tag)
      assert.equal(metrics.length, 4)
      const pFile = metrics[3]
      assert.equal(pFile.kind, "file")
      assert.ok(pFile.width >= 98 && pFile.width <= 106, `${tag}: phone file tile stays unchanged (~102px), got ${pFile.width}`)
      assert.equal(pFile.height, wFile.height, `${tag}: phone file tile height stays ${wFile.height}, got ${pFile.height}`)
      for (const tile of metrics) {
        assert.ok(tile.remove.width >= 44 && tile.remove.height >= 44, `${tag}: phone remove touch area must stay >=44x44, got ${tile.remove.width}x${tile.remove.height}`)
        assert.equal(tile.remove.borderTopWidth, "0px", `${tag}: phone remove must not draw a bordered box`)
        assert.equal(tile.remove.borderRightWidth, "0px", `${tag}: phone remove must not draw a bordered box`)
        assert.equal(tile.remove.backgroundColor, "rgba(0, 0, 0, 0)", `${tag}: phone remove must be transparent`)
        assert.ok(tile.icon.width <= 14 && tile.icon.height <= 14, `${tag}: phone remove draws only the small x`)
        assert.ok(tile.name.right <= tile.remove.left + 1, `${tag}: phone remove (${tile.remove.left}) must not cover words (${tile.name.right}) on ${tile.kind}`)
      }
      for (let i = 0; i < 3; i++) {
        const n = metrics[i]
        const px = pixelChecks[i]
        assert.ok(n.width >= 134 && n.width <= 182, `${tag}[${i}]: phone note tile width up to ~180px, got ${n.width}`)
        assert.equal(n.height, pFile.height, `${tag}[${i}]: phone note tile height (${n.height}) must stay 56px matching file tile (${pFile.height})`)
        assert.equal(n.remove.borderLeftWidth, "0px", `${tag}[${i}]: phone note remove draws no vertical rule`)
        assert.notEqual(n.name.whiteSpace, "nowrap", `${tag}[${i}]: phone note label wraps up to 2 lines`)
        assert.ok(n.name.lineHeight >= n.name.fontSize * 1.2, `${tag}[${i}]: phone line-height (${n.name.lineHeight}px) must exceed font-size (${n.name.fontSize}px) by >=1.2x so descenders are not clipped`)
        assert.ok(n.name.bottom <= n.bottom - 1, `${tag}[${i}]: phone note label bottom (${n.name.bottom}) must fit inside tile inner bottom (${n.bottom - 1})`)
        assert.ok(n.name.top >= n.glyph.bottom - 0.5, `${tag}[${i}]: phone note label top (${n.name.top}) must sit below NOTE pill (${n.glyph.bottom})`)
        assert.ok(px.totalTextInk > 100, `${tag}[${i}]: expected visible text ink, got ${px.totalTextInk}`)
        assert.equal(px.clipRowInk, 0, `${tag}[${i}] (${n.name.text}): bottom clip row y=${px.clipRowY} has ${px.clipRowInk} ink pixels (descender cut off! ${JSON.stringify(px)})`)
      }
    }
  }
})
