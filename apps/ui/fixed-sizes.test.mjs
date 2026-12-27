// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What arrives or is filtered inside a window never changes the size of the window's own parts: measured in the browser's layout.
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"
import { build } from "esbuild"
import { chromium } from "playwright-core"
import { terminalOsStyles } from "@chariox/ui-shell/terminal-os/styles"
import { filesStyles } from "@chariox/ui-shell/terminal-os/programs/files/files-styles"

const executablePath = [process.env.CHROME_PATH, "/usr/bin/google-chrome", "/usr/bin/chromium", chromium.executablePath()].find(path => path && existsSync(path))

async function openPage(t) {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) { t.skip("No local browser installed"); return null }
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 1000, height: 800 } })
  return {
    page,
    /** The height of each match of `selector` in the shell. */
    heights: async (html, selector) => {
      await page.setContent(`<!doctype html><style>${terminalOsStyles}${filesStyles}</style><div class="terminal-os">${html}</div>`)
      return page.locator(selector).evaluateAll(nodes => nodes.map(node => Math.round(node.getBoundingClientRect().height)))
    },
  }
}

test("the Apps sheet keeps its height whatever the search finds", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const tile = '<div class="desktop-tile desktop-app-tile"><span class="desktop-icon-bubble"></span><span class="desktop-tile-caption"><strong>App</strong></span></div>'
  const sheet = count => `<div class="shell-overlay apps-launcher"><div class="shortcut-sheet apps-launcher-sheet" role="dialog"><label class="command-search"><input type="search"></label><div class="desktop-icon-grid apps-launcher-grid">${tile.repeat(count)}</div></div></div>`
  const heights = []
  for (const count of [0, 1, 10, 80]) heights.push(...await opened.heights(sheet(count), ".apps-launcher-sheet"))
  assert.equal(new Set(heights).size, 1, `heights with 0, 1, 10 and 80 apps: ${heights}`)
  assert.ok(heights[0] > 300 && heights[0] < 800)
})

test("Files keeps the path's row while the folder is still being asked for", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({ stdin: { contents: `
    import { createElement } from "react"
    import { renderToStaticMarkup } from "react-dom/server.browser"
    import { FilesPathBar, FilesPathPlace } from "./files-path-bar.js"
    const nothing = () => {}
    export const waiting = renderToStaticMarkup(createElement(FilesPathPlace))
    export const known = renderToStaticMarkup(createElement(FilesPathBar, { folder: "/home/project", go: nothing, drag: { over: null, target: () => ({}) }, typing: false, setTyping: nothing, goTo: nothing, refocus: nothing }))
  `, resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os/programs/files") }, bundle: true, write: false, format: "iife", globalName: "bar", platform: "browser", define: { "process.env.NODE_ENV": '"production"' } })
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  const { waiting, known } = await opened.page.evaluate(() => ({ waiting: globalThis.bar.waiting, known: globalThis.bar.known }))
  const [before, after] = await opened.heights(waiting + known, ".files-path")
  assert.ok(before > 20)
  assert.equal(before, after)
})

test("row 2708: phone sub-agent tree controls and Agents panel search-match rows meet 44px touch targets while desktop stays compact", { timeout: 60_000 }, async t => {
  const opened = await openPage(t)
  if (!opened) return
  const bundle = await build({
    stdin: {
      contents: `
        import { createElement } from "react"
        import { flushSync } from "react-dom"
        import { createRoot } from "react-dom/client"
        import { RoomSubAgentTree } from "./sub-agent-ui.js"
        import { agentsPanelStyles } from "./agents-panel/agents-panel-styles.js"
        import { agentsPanelMoreStyles } from "./agents-panel/agents-panel-more-styles.js"
        import { NavRowButton } from "../design-system/NavRowButton.js"
        const noop = () => {}
        const roots = [{
          id: "root-1",
          name: "Coordinator",
          icon: "working",
          label: "Running",
          rows: [{
            id: "sub-1",
            name: "Worker A",
            word: "running",
            label: "Running",
            children: [{ id: "sub-2", name: "Helper B", word: "idle", label: "Idle", children: [] }],
          }],
        }]
        export const styles = agentsPanelStyles + "\\n" + agentsPanelMoreStyles
        export function mount(host) {
          flushSync(() => {
            createRoot(host).render(createElement("div", { className: "shell" },
              createElement(RoomSubAgentTree, {
                roots,
                fallbackRows: [],
                selectedSubAgentId: "sub-1",
                unreachable: false,
                collapsed: false,
                onFocusRoomAgent: noop,
                onSelectSubAgent: noop,
              }),
              createElement("aside", { className: "agents-panel", "data-phone-start-panel": "" },
                createElement("div", { className: "agents-list" },
                  createElement(NavRowButton, { className: "agents-row-match", "data-agent-match": "k1:a1" },
                    createElement("span", null, "Matched line in transcript"),
                  ),
                ),
              ),
            ))
          })
        }
      `,
      resolveDir: join(import.meta.dirname, "../../packages/ui-shell/dist/terminal-os"),
    },
    bundle: true,
    write: false,
    format: "iife",
    globalName: "agentNavFixture",
    platform: "browser",
    define: { "process.env.NODE_ENV": '"production"', "import.meta.url": '"https://chariox.local/app.js"' },
  })

  await opened.page.setViewportSize({ width: 390, height: 844 })
  await opened.page.setContent(`<!doctype html><style>${terminalOsStyles}</style><div class="terminal-os" id="host"></div>`)
  await opened.page.addScriptTag({ content: bundle.outputFiles[0].text })
  await opened.page.evaluate(() => {
    const s = document.createElement("style")
    s.textContent = globalThis.agentNavFixture.styles
    document.head.append(s)
    globalThis.agentNavFixture.mount(document.getElementById("host"))
  })

  const phone = await opened.page.evaluate(() => {
    const rect = sel => {
      const el = document.querySelector(sel)
      if (!el) return null
      const r = el.getBoundingClientRect()
      return { w: Math.round(r.width * 10) / 10, h: Math.round(r.height * 10) / 10 }
    }
    return {
      overflowX: document.documentElement.scrollWidth > window.innerWidth,
      rootOpen: rect('[data-sub-agent-tree-node="root-1"]'),
      childOpen: rect('[data-sub-agent-tree-node="sub-1"]'),
      rootToggle: rect('[data-action="toggle-sub-agent-tree"]'),
      searchMatch: rect(".agents-row-match"),
    }
  })
  assert.equal(phone.overflowX, false, "phone sub-agent tree and search matches must not overflow horizontally")
  for (const [name, box] of Object.entries(phone)) {
    if (name === "overflowX") continue
    assert.ok(box, `expected rendered agent nav control ${name}`)
    assert.ok(box.h >= 44, `phone ${name} height ${box.h} < 44`)
    if (name === "rootToggle") {
      assert.ok(box.w >= 44, `phone ${name} width ${box.w} < 44`)
    }
  }

  await opened.page.setViewportSize({ width: 1440, height: 900 })
  const desktop = await opened.page.evaluate(() => ({
    rootOpenH: Math.round(document.querySelector('[data-sub-agent-tree-node="root-1"]').getBoundingClientRect().height),
    rootToggleH: Math.round(document.querySelector('[data-action="toggle-sub-agent-tree"]').getBoundingClientRect().height),
    searchMatchH: Math.round(document.querySelector(".agents-row-match").getBoundingClientRect().height),
  }))
  assert.ok(desktop.rootOpenH <= 32, `desktop .sub-agent-tree-open should stay compact, got ${desktop.rootOpenH}`)
  assert.ok(desktop.rootToggleH <= 24, `desktop .sub-agent-tree-toggle should stay compact, got ${desktop.rootToggleH}`)
  assert.ok(desktop.searchMatchH <= 24, `desktop .agents-row-match should stay compact, got ${desktop.searchMatchH}`)
})
