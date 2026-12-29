// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2925: note tiles in the prompt bar are wider (up to ~180px, 2 lines, same height as file/image tiles),
// and on phone the remove button keeps a 44x44 touch area with only the small x drawn and no overlap over the words.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { createRequire } from "node:module"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "../dist/terminal-os/styles.js"
import { promptBarStyles } from "../dist/terminal-os/prompt-bar-styles.js"
import { phonePromptStyles } from "../dist/terminal-os/phone-prompt-styles.js"

const require = createRequire(import.meta.url)
const { build } = require(require.resolve("esbuild", { paths: [join(import.meta.dirname, "../../../apps/ui"), join(import.meta.dirname, "../../..")] }))
const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", "/opt/google/chrome/chrome", chromium.executablePath()].find(p => p && existsSync(p))

async function renderMarkup() {
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { renderToStaticMarkup } from "react-dom/server.browser"
        import { noteFile, noteMime } from "@chariox/terminal-domain"
        import { PromptAttachmentTiles } from "./prompt-attachment-tiles.js"
        const n1 = noteFile({ quote: "US defends attack on Cuba", comment: "Check BBC headline and summary", source: { kind: "kernel_browser", url: "https://www.bbc.com/news" } })
        const n2 = noteFile({ quote: "US and Cuba trade verbal blows", comment: "Compare Guardian wording on UN vote", source: { kind: "kernel_browser", url: "https://www.theguardian.com/international" } })
        export const html = renderToStaticMarkup(createElement(PromptAttachmentTiles, {
          attachments: [
            { url: "blob:n1", mime: noteMime, filename: n1.name },
            { url: "blob:n2", mime: noteMime, filename: n2.name },
            { url: "blob:f1", mime: "application/pdf", filename: "report.pdf" },
          ],
          onRemove: () => {},
          onEdit: () => {},
        }))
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

test("Row 2925: note tiles show up to 2 lines up to 180px wide and phone remove draws only the small x with 44x44 touch area", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return }
  assert.ok(executablePath)
  const script = await renderMarkup()
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage", "--no-sandbox"] })
  t.after(() => browser.close())

  const measureAt = async (width, height) => {
    const page = await browser.newPage({ viewport: { width, height } })
    t.after(() => page.close())
    await page.setContent(`<!doctype html><html><head><style>${terminalOsStyles}\n${promptBarStyles}\n${phonePromptStyles}</style></head><body><div class="terminal-os"><div class="shell variant-a"><div class="prompt-bar"><div class="prompt-box" id="box"></div></div></div></div></body></html>`)
    await page.addScriptTag({ content: script })
    await page.evaluate(() => { document.getElementById("box").innerHTML = globalThis.tiles.html })
    return page.evaluate(() => {
      const tiles = [...document.querySelectorAll("[data-attachment-tile]")]
      return tiles.map(tile => {
        const kind = tile.getAttribute("data-kind")
        const rect = tile.getBoundingClientRect()
        const glyph = tile.querySelector(".prompt-file-glyph")?.getBoundingClientRect()
        const nameEl = tile.querySelector(".prompt-file-name")
        const nameRect = nameEl?.getBoundingClientRect()
        const nameCs = nameEl ? getComputedStyle(nameEl) : null
        const remEl = tile.querySelector(".prompt-file-remove")
        const remRect = remEl?.getBoundingClientRect()
        const remCs = remEl ? getComputedStyle(remEl) : null
        const iconRect = remEl?.querySelector(".icon")?.getBoundingClientRect()
        return {
          kind,
          width: Math.round(rect.width),
          height: Math.round(rect.height),
          glyph: glyph ? { top: Math.round(glyph.top), bottom: Math.round(glyph.bottom), height: Math.round(glyph.height) } : null,
          name: nameRect ? {
            text: nameEl.textContent?.trim(),
            width: Math.round(nameRect.width),
            height: Math.round(nameRect.height),
            top: Math.round(nameRect.top),
            right: Math.round(nameRect.right),
            whiteSpace: nameCs.whiteSpace,
          } : null,
          remove: remRect ? {
            width: Math.round(remRect.width),
            height: Math.round(remRect.height),
            left: Math.round(remRect.left),
            borderTopWidth: remCs.borderTopWidth,
            borderRightWidth: remCs.borderRightWidth,
            backgroundColor: remCs.backgroundColor,
            opacity: remCs.opacity,
          } : null,
          icon: iconRect ? { width: Math.round(iconRect.width), height: Math.round(iconRect.height) } : null,
        }
      })
    })
  }

  // Desktop 1440x900
  const wide = await measureAt(1440, 900)
  assert.equal(wide.length, 3)
  const [wNote1, wNote2, wFile] = wide
  assert.equal(wFile.kind, "file")
  assert.ok(wFile.width >= 54 && wFile.width <= 58, `desktop file tile stays square ~56px, got ${wFile.width}`)
  assert.ok(wFile.height >= 54 && wFile.height <= 58, `desktop file tile height ~56px, got ${wFile.height}`)
  for (const n of [wNote1, wNote2]) {
    assert.equal(n.kind, "note")
    assert.ok(n.width >= 110 && n.width <= 182, `desktop note tile must be wider up to ~180px, got ${n.width}`)
    assert.equal(n.height, wFile.height, `desktop note tile height (${n.height}) must match file tile (${wFile.height})`)
    assert.notEqual(n.name.whiteSpace, "nowrap", "desktop note label must wrap up to 2 lines")
    assert.ok(n.name.height >= 20 && n.name.height <= 32, `desktop 2-line note label height must fit 2 lines, got ${n.name.height}`)
    assert.ok(n.name.top >= n.glyph.bottom - 1, `desktop note label top (${n.name.top}) must sit below NOTE pill (${n.glyph.bottom})`)
  }

  // Phone 390x844
  const phone = await measureAt(390, 844)
  assert.equal(phone.length, 3)
  const [pNote1, pNote2, pFile] = phone
  assert.equal(pFile.kind, "file")
  assert.ok(pFile.width >= 98 && pFile.width <= 106, `phone file tile stays unchanged (~102px), got ${pFile.width}`)
  assert.equal(pFile.height, wFile.height, `phone file tile height stays ${wFile.height}, got ${pFile.height}`)
  for (const tile of phone) {
    assert.ok(tile.remove.width >= 44 && tile.remove.height >= 44, `phone remove touch area must stay >=44x44, got ${tile.remove.width}x${tile.remove.height}`)
    assert.equal(tile.remove.borderTopWidth, "0px", `phone remove must not draw a bordered 44x44 box, got borderTopWidth=${tile.remove.borderTopWidth}`)
    assert.equal(tile.remove.borderRightWidth, "0px", `phone remove must not draw a bordered 44x44 box, got borderRightWidth=${tile.remove.borderRightWidth}`)
    assert.equal(tile.remove.backgroundColor, "rgba(0, 0, 0, 0)", `phone remove must be transparent with only the small x drawn, got bg=${tile.remove.backgroundColor}`)
    assert.ok(tile.icon.width <= 14 && tile.icon.height <= 14, `phone remove draws only the small x, got icon ${tile.icon.width}x${tile.icon.height}`)
    assert.ok(tile.name.right <= tile.remove.left + 1, `phone remove (${tile.remove.left}) must not cover words (${tile.name.right}) on ${tile.kind}`)
  }
  for (const n of [pNote1, pNote2]) {
    assert.ok(n.width >= 134 && n.width <= 182, `phone note tile must be wider up to ~180px, got ${n.width}`)
    assert.equal(n.height, pFile.height, `phone note tile height (${n.height}) must match file tile (${pFile.height})`)
    assert.notEqual(n.name.whiteSpace, "nowrap", "phone note label must wrap up to 2 lines")
    assert.ok(n.name.height >= 20 && n.name.height <= 32, `phone 2-line note label height must fit 2 lines, got ${n.name.height}`)
  }
})
