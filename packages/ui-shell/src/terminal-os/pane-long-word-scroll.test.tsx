// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { loadMarkdownLibrary } from "./markdown-library-chunk.js"
import { PaneMarkdown } from "./pane-content.js"
import { workspaceRelative } from "./pane-activity.js"
import { paneStyles } from "./pane-styles.js"

test("Row 2764: rendering and scrolling back over a 524,288-letter unbroken word never hangs (< 200 ms) and loses no text", async t => {
  await loadMarkdownLibrary()
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const measureRender = async (text: string) => {
    const t0 = performance.now()
    await act(async () => { root.render(<PaneMarkdown text={text} />) })
    return performance.now() - t0
  }

  // Warm React + markdown-it once with a tiny reply.
  await measureRender("warm")

  // Fail-fast gate on 65,536 unbroken letters (quadratic filePattern already stalls > 2,000 ms here before the fix).
  const word64k = `S${"a".repeat(65_534)}E`
  const ms64k = await measureRender(word64k)
  assert.ok(ms64k < 200, `65,536-letter unbroken word took ${ms64k.toFixed(1)} ms (limit 200 ms)`)
  assert.equal(host.textContent, word64k, "no character of the 65,536-letter word may be lost")

  // Exact Row 2764 size: 524,288 letters without a space.
  const word512k = `BEGIN${"x".repeat(524_279)}END!`
  assert.equal(word512k.length, 524_288)
  const ms512k = await measureRender(word512k)
  assert.ok(ms512k < 200, `524,288-letter unbroken word took ${ms512k.toFixed(1)} ms (limit 200 ms)`)
  assert.equal(host.textContent, word512k, "nothing of the 524,288-letter answer may be lost")
  const renderedHtml = host.innerHTML

  // Adversarial variants with '*', '.', and file names in the same paragraph stay linear too.
  for (const [label, sample] of [
    ["named-file-plus-512k", `Saved chart.png and ${"z".repeat(524_288)}`],
    ["star-plus-512k", `Saved chart.png and *${"a".repeat(524_287)}`],
    ["mid-star-512k", `Saved chart.png and ${"a".repeat(262_144)}*${"a".repeat(262_143)}`],
  ] as const) {
    const ms = await measureRender(sample)
    assert.ok(ms < 200, `${label} took ${ms.toFixed(1)} ms (limit 200 ms)`)
    assert.equal(host.textContent, sample, `${label}: nothing of the answer may be lost`)
  }

  // workspaceRelative also stays linear on long slash-heavy unbroken text.
  const slash512k = "/a".repeat(262_144)
  const ws0 = performance.now()
  assert.equal(workspaceRelative(slash512k, "/work"), slash512k)
  const wsMs = performance.now() - ws0
  assert.ok(wsMs < 200, `workspaceRelative on 512 KB slashes took ${wsMs.toFixed(1)} ms (limit 200 ms)`)

  // Real Chromium scroll-back over the rendered 524,288-letter answer inside a content-visibility: auto transcript.
  const fs = await import("node:fs")
  const chromePath = ["/opt/google/chrome/chrome", "/usr/bin/chromium", "/usr/bin/google-chrome"].find(p => fs.existsSync(p))
  if (!chromePath) return
  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(async () => { await browser.close() })
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } })
  try {
    const fillerTurns = Array.from({ length: 24 }, (_, i) =>
      `<article class="ap-turn"><div class="ap-md"><p>Turn ${i + 2}: normal answer with regular words so the transcript scrolls across multiple screens.</p></div></article>`,
    ).join("")
    await page.setContent(`<!doctype html><html><head><meta charset="utf-8"><style>
      ${paneStyles}
      html, body { margin: 0; height: 100%; overflow: hidden; font: 15px/1.6 sans-serif; }
      #scroller { height: 100vh; overflow-y: auto; padding: 16px 24px; box-sizing: border-box; width: 760px; }
    </style></head><body><div id="scroller">
      <article class="ap-turn" id="long-turn">${renderedHtml}</article>
      ${fillerTurns}
      <article class="ap-turn latest"><div class="ap-md"><p>Latest turn at bottom.</p></div></article>
    </div></body></html>`)
    const result = await page.evaluate(async () => {
      const scroller = document.getElementById("scroller")!
      scroller.scrollTop = scroller.scrollHeight
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))
      const gaps: number[] = []
      let last = performance.now()
      const stepScroll = async (target: number) => {
        scroller.scrollTop = target
        await new Promise<void>(resolve => requestAnimationFrame(() => {
          const now = performance.now()
          gaps.push(now - last)
          last = now
          resolve()
        }))
      }
      // Scroll back up to the top over the 524,288-letter turn in steps.
      const start = scroller.scrollTop
      for (let i = 1; i <= 10; i++) {
        await stepScroll(Math.round(start * (1 - i / 10)))
      }
      await stepScroll(0)
      const text = document.getElementById("long-turn")!.textContent ?? ""
      return {
        maxGapMs: Math.max(...gaps),
        len: text.length,
        startsOk: text.startsWith("BEGINxxx"),
        endsOk: text.endsWith("xxxEND!"),
      }
    })
    assert.ok(result.maxGapMs < 200, `Chromium scroll-back standstill was ${result.maxGapMs.toFixed(1)} ms (limit 200 ms)`)
    assert.equal(result.len, 524_288, "Chromium DOM keeps all 524,288 characters")
    assert.equal(result.startsOk, true)
    assert.equal(result.endsOk, true)
  } finally {
    await page.close()
  }
})
