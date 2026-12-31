// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2778: the shell never paints over the person's page (no left-edge shadow from a pinned Agents panel,
// no upward shadow from the Prompt card, and no 1 px --paper strip along the bottom or right edge of an
// odd-sized .kernel-browser-page on desktop or phone). Compares the full .kernel-browser-page rectangle of
// a pure-white page against plain Chrome across desktop and phone viewports in light and dark themes.
import assert from "node:assert/strict"
import { existsSync, mkdirSync, writeFileSync } from "node:fs"
import path from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"
import { inflateSync } from "node:zlib"

const { build } = await import(process.env.ESBUILD_MODULE ?? "esbuild")
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? "playwright-core")
const src = relative => fileURLToPath(new URL(relative, import.meta.url))

const bundle = await build({
  stdin: {
    contents: `
      export { stylesheet } from ${JSON.stringify(src("../src/styles.ts"))};
      export { browserStyles } from ${JSON.stringify(src("../src/styles/screenshot.ts"))};
      export { terminalOsStyles } from ${JSON.stringify(src("../src/terminal-os/styles.ts"))};
      export { promptBarStyles } from ${JSON.stringify(src("../src/terminal-os/prompt-bar-styles.ts"))};
      export { phoneShellStyles } from ${JSON.stringify(src("../src/terminal-os/phone-shell-styles.ts"))};
      export { phonePromptStyles } from ${JSON.stringify(src("../src/terminal-os/phone-prompt-styles.ts"))};
      export { phoneBrowserStyles } from ${JSON.stringify(src("../src/kernel-browser/phone-browser-pages.tsx"))};
      export { paintTheme } from ${JSON.stringify(src("../src/terminal-os/theme-paint.ts"))};
      export { browserPageWantedSize, browserPageFill } from ${JSON.stringify(src("../src/kernel-browser/BrowserPageSurface.tsx"))};
      export { browserPageGeometry } from ${JSON.stringify(src("../src/kernel-browser/browser-page-geometry.ts"))};
      export { nativeWindowBox } from ${JSON.stringify(src("../src/kernel-browser/modal.tsx"))};
    `,
    resolveDir: src(".."),
  },
  bundle: true,
  format: "iife",
  globalName: "EdgeProof",
  jsx: "automatic",
  target: "es2022",
  write: false,
})

function decodePng(buf) {
  assert.equal(buf.toString("ascii", 1, 4), "PNG", "expected PNG buffer")
  let offset = 8, width = 0, height = 0, bitDepth = 0, colorType = 0
  const idat = []
  while (offset < buf.length) {
    const len = buf.readUInt32BE(offset)
    const type = buf.toString("ascii", offset + 4, offset + 8)
    const data = buf.subarray(offset + 8, offset + 8 + len)
    if (type === "IHDR") {
      width = data.readUInt32BE(0)
      height = data.readUInt32BE(4)
      bitDepth = data[8]
      colorType = data[9]
    } else if (type === "IDAT") {
      idat.push(data)
    } else if (type === "IEND") {
      break
    }
    offset += 12 + len
  }
  assert.equal(bitDepth, 8, `unsupported PNG bitDepth=${bitDepth}`)
  const bpp = colorType === 6 ? 4 : colorType === 2 ? 3 : 0
  assert.ok(bpp > 0, `unsupported PNG colorType=${colorType}`)
  const raw = inflateSync(Buffer.concat(idat))
  const stride = width * bpp
  const pixels = new Uint8Array(width * height * bpp)
  const paeth = (a, b, c) => {
    const p = a + b - c
    const pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c)
    return pa <= pb && pa <= pc ? a : pb <= pc ? b : c
  }
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)]
    const rowOff = y * (stride + 1) + 1
    const dstOff = y * stride
    for (let x = 0; x < stride; x++) {
      const byte = raw[rowOff + x]
      const a = x >= bpp ? pixels[dstOff + x - bpp] : 0
      const b = y > 0 ? pixels[dstOff - stride + x] : 0
      const c = x >= bpp && y > 0 ? pixels[dstOff - stride + x - bpp] : 0
      let val = byte
      if (filter === 1) val = (byte + a) & 255
      else if (filter === 2) val = (byte + b) & 255
      else if (filter === 3) val = (byte + ((a + b) >> 1)) & 255
      else if (filter === 4) val = (byte + paeth(a, b, c)) & 255
      pixels[dstOff + x] = val
    }
  }
  return {
    width,
    height,
    rgb(x, y) {
      const i = (y * width + x) * bpp
      return [pixels[i], pixels[i + 1], pixels[i + 2]]
    },
  }
}

const executablePath = [
  process.env.CHROMIUM_EXECUTABLE,
  process.env.CHROME_PATH,
  process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE,
  "/opt/google/chrome/chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
].find(p => p && existsSync(p))

const SHOT_DIR = process.env.ROW2778_SHOT_DIR || ""
const SHOT_PREFIX = process.env.ROW2778_SHOT_PREFIX || "shot"

const CASES = [
  // Full-height tiled desktop Browser window with odd page height (647px), pinned Agents panel beside it, Prompt card directly below.
  { name: "desktop-light-original", viewport: { width: 1680, height: 831 }, look: "original", phone: false },
  { name: "desktop-dark-tokyonight", viewport: { width: 1680, height: 831 }, look: "tokyonight", phone: false },
  { name: "desktop-light-opal", viewport: { width: 1680, height: 831 }, look: "opal-light", phone: false },
  { name: "desktop-dark-opal", viewport: { width: 1680, height: 831 }, look: "opal-dark", phone: false },
  // Phone-size window with odd viewport dimensions (391x845 -> 391x715 page area) in light and dark themes.
  { name: "phone-light-original", viewport: { width: 391, height: 845 }, look: "original", phone: true },
  { name: "phone-dark-opal", viewport: { width: 391, height: 845 }, look: "opal-dark", phone: true },
]

test("row 2778: full .kernel-browser-page white pixels equal plain Chrome on odd desktop and phone panes in light and dark themes", { timeout: 60_000 }, async t => {
  assert.ok(executablePath, "No real Chrome executable found")
  if (SHOT_DIR) mkdirSync(SHOT_DIR, { recursive: true })
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(() => browser.close())

  // Baseline: plain Chrome rendering a pure white page.
  const plainPage = await browser.newPage({ viewport: { width: 400, height: 200 }, deviceScaleFactor: 1 })
  await plainPage.setContent("<!doctype html><style>html,body{margin:0;background:#ffffff;width:100%;height:100%}</style>")
  const plainPng = decodePng(await plainPage.screenshot())
  await plainPage.close()
  const plainRgb = plainPng.rgb(0, 0)
  assert.deepEqual(plainRgb, [255, 255, 255], `plain Chrome baseline must be pure white, got ${JSON.stringify(plainRgb)}`)

  for (const cfg of CASES) {
    await t.test(cfg.name, async () => {
      const page = await browser.newPage({ viewport: cfg.viewport, deviceScaleFactor: 1 })
      t.after(() => page.close())
      await page.setContent(`<!doctype html>
<html data-route-shell="terminal">
<head><meta charset="utf-8"><style>html,body{margin:0;padding:0;width:100%;height:100%;overflow:hidden}</style></head>
<body><div id="root"></div></body></html>`)
      await page.addScriptTag({ content: bundle.outputFiles[0].text })

      const metrics = await page.evaluate((c) => {
        const {
          stylesheet, browserStyles, terminalOsStyles, promptBarStyles, phoneShellStyles, phonePromptStyles, phoneBrowserStyles,
          paintTheme, browserPageWantedSize, browserPageFill, browserPageGeometry, nativeWindowBox,
        } = window.EdgeProof

        const style = document.createElement("style")
        style.textContent = `${stylesheet}\n${browserStyles}\n${terminalOsStyles}\n${promptBarStyles}\n${phoneShellStyles}\n${phonePromptStyles}\n${phoneBrowserStyles}\n`
        document.head.append(style)

        const root = document.getElementById("root")
        root.className = "terminal-os"
        paintTheme(root, c.look)

        const shellClass = c.phone ? "shell variant-a" : "shell variant-a agents-panel-beside"
        const winStyle = c.phone
          ? "left: 0; top: 0; right: 0; bottom: 0;"
          : "left: 4px; top: 4px; right: 4px; bottom: 4px;"
        root.innerHTML = `
          <div class="${shellClass}"${c.phone ? ' data-phone-window="true"' : ""}>
            <header class="system-bar"></header>
            ${c.phone ? "" : '<nav class="dock"></nav>'}
            ${c.phone ? "" : '<div class="agents-panel-host" style="display:contents"><aside class="agents-panel pinned" data-agents-panel data-pinned="true" data-width="compact"></aside></div>'}
            <main class="desktop" data-desk-active="true">
              <div class="desktop-home" inert></div>
              <div class="window-layer">
                <section class="window-frame tiled-window window-browser focused" style="${winStyle}">
                  <div class="window-body" style="flex: 1 1 auto; min-height: 0;">
                    ${c.phone ? '<div class="workspace-browser" style="width:100%;height:100%;">' : ""}
                    <section class="kernel-browser-window" data-embedded${c.phone ? ' data-phone="true"' : ""}>
                      ${c.phone ? "" : '<div class="kernel-browser-tabstrip"><div class="kernel-browser-tabs"><div class="kernel-browser-tab" data-selected><button type="button" role="tab">White</button></div></div></div>'}
                      ${c.phone ? "" : '<form class="kernel-browser-toolbar"><input class="kernel-browser-omnibox" value="http://white.test/"></form>'}
                      <div class="kernel-browser-page">
                        <div class="kernel-browser-plain">
                          <div class="kernel-browser-plain-page">
                            <div class="kernel-browser-layer">
                              <div class="kernel-browser-page-surface" data-paint-mode="mirror">
                                <div class="kernel-browser-page-inputs">
                                  <div class="kernel-browser-mirror"></div>
                                </div>
                              </div>
                            </div>
                          </div>
                        </div>
                      </div>
                    </section>
                    ${c.phone ? "</div>" : ""}
                  </div>
                </section>
              </div>
            </main>
            <div class="prompt-bar" data-has-prompt-settings="true"><div class="prompt-box" style="height: 52px;"></div></div>
          </div>
        `

        const pageEl = root.querySelector(".kernel-browser-page")
        const surface = root.querySelector(".kernel-browser-page-surface")
        const mirror = root.querySelector(".kernel-browser-mirror")

        for (const anim of document.getAnimations()) anim.finish()

        const pageRect = pageEl.getBoundingClientRect()
        const surfRect = surface.getBoundingClientRect()
        const wanted = browserPageWantedSize({ width: surfRect.width, height: surfRect.height })
        const fill = browserPageFill({ width: surfRect.width, height: surfRect.height }, wanted)
        const g = browserPageGeometry(1103, { width: surfRect.width, height: surfRect.height }, wanted, "top", wanted)
        mirror.style.left = `${g.left}px`
        mirror.style.top = `${g.top}px`
        mirror.style.width = `${g.width}px`
        mirror.style.height = `${g.height}px`
        mirror.style.background = "#ffffff"

        const panel = root.querySelector(".agents-panel")
        const frame = root.querySelector(".window-frame")
        const frameCornerRadius = frame ? Math.ceil(parseFloat(getComputedStyle(frame).borderBottomLeftRadius) || 0) : 0
        const nativeOdd = nativeWindowBox({ width: 1305, height: 722 }, { width: 1305, height: 87 }, { width: 1306, height: 636 }, true)
        return {
          pageRect: { x: pageRect.x, y: pageRect.y, width: pageRect.width, height: pageRect.height },
          surfRect: { x: surfRect.x, y: surfRect.y, width: surfRect.width, height: surfRect.height },
          wanted,
          fill,
          frameCornerRadius,
          nativeOdd,
          panelShadow: panel ? getComputedStyle(panel).boxShadow : null,
          panelZ: panel ? getComputedStyle(panel).zIndex : null,
        }
      }, cfg)

      // Capture the FULL parent .kernel-browser-page rectangle (including odd last row and odd last column).
      const clip = {
        x: Math.round(metrics.pageRect.x),
        y: Math.round(metrics.pageRect.y),
        width: Math.round(metrics.pageRect.width),
        height: Math.round(metrics.pageRect.height),
      }
      const pageBuf = await page.screenshot({ clip })
      if (SHOT_DIR) {
        const fullBuf = await page.screenshot()
        writeFileSync(path.join(SHOT_DIR, `${SHOT_PREFIX}-${cfg.name}-full.png`), fullBuf)
        writeFileSync(path.join(SHOT_DIR, `${SHOT_PREFIX}-${cfg.name}-page.png`), pageBuf)
      }
      const png = decodePng(pageBuf)

      const midY = Math.floor(png.height / 2)
      const leftRamp = Array.from({ length: 16 }, (_, x) => png.rgb(x, midY))
      const bottomLine = [png.rgb(Math.floor(png.width / 4), png.height - 1), png.rgb(Math.floor(png.width / 2), png.height - 1), png.rgb(Math.floor((png.width * 3) / 4), png.height - 1)]

      // 1. Surface fills the entire parent .kernel-browser-page, even wanted size covers it at 1:1 scale,
      //    and live-resize nativeWindowBox covers the full odd parent area too.
      assert.equal(Math.round(metrics.surfRect.width), clip.width, `${cfg.name}: surface width must match full .kernel-browser-page width`)
      assert.equal(Math.round(metrics.surfRect.height), clip.height, `${cfg.name}: surface height must match full .kernel-browser-page height`)
      assert.equal(metrics.wanted.width % 2, 0, `${cfg.name}: wanted width ${metrics.wanted.width} must be even`)
      assert.equal(metrics.wanted.height % 2, 0, `${cfg.name}: wanted height ${metrics.wanted.height} must be even`)
      assert.ok(metrics.wanted.width >= clip.width && metrics.wanted.height >= clip.height, `${cfg.name}: wanted ${JSON.stringify(metrics.wanted)} must cover full page ${clip.width}x${clip.height}`)
      assert.equal(metrics.fill, 1, `${cfg.name}: 1 px parity overhang must stay unscaled (fill=1)`)
      assert.deepEqual(metrics.nativeOdd.box, { left: 0, top: 0, width: 1305, height: 722 }, `${cfg.name}: nativeWindowBox must cover full odd parent area`)

      // 2. Desktop pinned panel keeps its lift shadow on the wallpaper beside the window.
      if (!cfg.phone) {
        assert.ok(metrics.panelShadow && metrics.panelShadow !== "none", `${cfg.name}: pinned agents-panel should keep its shadow beside the window`)
      }

      // 3. Every single pixel of the FULL .kernel-browser-page rectangle outside desktop window frame bottom corners
      //    (0 on phone -> 100% of all 391x715 pixels, including row y=714 and column x=390) equals plain Chrome [255,255,255].
      const corner = metrics.frameCornerRadius > 0 ? metrics.frameCornerRadius + 4 : 0
      for (let y = 0; y < png.height; y++) {
        for (let x = 0; x < png.width; x++) {
          if (corner > 0 && y >= png.height - corner && (x < corner || x >= png.width - corner)) continue
          const rgb = png.rgb(x, y)
          if (rgb[0] !== plainRgb[0] || rgb[1] !== plainRgb[1] || rgb[2] !== plainRgb[2]) {
            assert.deepEqual(
              rgb,
              plainRgb,
              `${cfg.name}: full .kernel-browser-page pixel (${x},${y}) of ${png.width}x${png.height} != white! got=${JSON.stringify(rgb)} want=${JSON.stringify(plainRgb)} leftRamp(y=${midY})=${JSON.stringify(leftRamp.map(r => r[0]))} bottomLine=${JSON.stringify(bottomLine)} panelZ=${metrics.panelZ}`,
            )
          }
        }
      }
    })
  }
})
