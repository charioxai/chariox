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
import { phoneShellStyles } from "@chariox/ui-shell/terminal-os/phone-shell-styles"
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

test("Row 2644: collapsed phone Room rail centers all controls on one axis with 44px targets and desktop unchanged", { timeout: 60_000 }, async t => {
  if (!executablePath && !process.env.REQUIRE_BROWSER_TESTS) return t.skip("No local browser installed")
  assert.ok(executablePath)
  const browser = await chromium.launch({ executablePath, headless: true, args: ["--disable-dev-shm-usage"] })
  t.after(() => browser.close())
  const iconSvg = `<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="3" width="18" height="18" /></svg>`
  const roomHtml = (width, height) => `<!doctype html><html data-theme="light"><head><meta name="viewport" content="width=device-width,initial-scale=1"><style>${terminalOsStyles}${phoneShellStyles}</style></head><body style="margin:0">
    <div class="terminal-os" data-look="opal-light"><div class="shell variant-a" style="width:${width}px;height:${height}px">
      <div class="window-frame window-room focused" style="width:${width}px;height:${Math.min(height, 700)}px;display:flex;flex-direction:column">
        <div class="room-shell inner-panel-collapsed" data-room-window style="display:grid;flex:1;min-height:0;grid-template-columns:42px minmax(0,1fr)">
          <aside class="inner-panel room-panel">
            <div class="inner-panel-head"><strong>Room</strong><span class="inner-panel-head-actions"><button type="button" data-action="toggle-room-panel" aria-label="Expand panel">${iconSvg}</button></span></div>
            <nav class="inner-panel-tabs" aria-label="Room views">
              <div class="nav-row-action"><button type="button" class="nav-row nav-row-primary active view-visible" data-room-panel="agents" aria-label="Agents">${iconSvg}<span>Agents</span><small class="nav-row-count">3</small></button></div>
              <div class="nav-row-action"><button type="button" class="nav-row nav-row-primary" data-room-panel="workflows" aria-label="Workflows">${iconSvg}<span>Workflows</span><small class="nav-row-count">0</small></button></div>
              <div class="nav-row-action"><button type="button" class="nav-row nav-row-primary" data-room-panel="collaborators" aria-label="Collaborators">${iconSvg}<span>Collaborators</span><small class="nav-row-count">1</small></button></div>
              <div class="nav-row-action room-view-closable"><button type="button" class="nav-row nav-row-primary" data-room-panel="browser" aria-label="Browser">${iconSvg}<span>Browser</span></button><button type="button" class="nav-row-trailing-action" aria-label="Close Browser">${iconSvg}</button></div>
              <div class="room-open-menu-anchor"><button type="button" class="nav-row nav-row-primary room-open-view" data-action="open-room-view" aria-label="Open a view">${iconSvg}<span class="room-open-label">Open</span></button></div>
            </nav>
            <div class="room-panel-regions">
              <div class="inner-panel-content room-section-items" role="group" aria-label="Room agents">
                <div class="room-agent-item has-agent-menu"><button type="button" class="inner-list-row nav-row nav-row-compact room-agent-row active" data-room-agent="a1" data-status="idle" aria-label="Alpha"><span class="compact-item-initial" aria-hidden="true">A</span><span class="room-agent-content"><span class="room-agent-primary"><strong>Alpha</strong><span class="room-agent-state"></span></span><span class="room-agent-secondary"><span></span></span></span></button></div>
                <div class="room-agent-item has-agent-menu"><button type="button" class="inner-list-row nav-row nav-row-compact room-agent-row" data-room-agent="a2" data-status="idle" aria-label="Beta"><span class="compact-item-initial" aria-hidden="true">B</span><span class="room-agent-content"><span class="room-agent-primary"><strong>Beta</strong><span class="room-agent-state"></span></span><span class="room-agent-secondary"><span></span></span></span></button></div>
                <div class="room-agent-item has-agent-menu"><button type="button" class="inner-list-row nav-row nav-row-compact room-agent-row" data-room-agent="a3" data-status="idle" aria-label="Gamma"><span class="compact-item-initial" aria-hidden="true">G</span><span class="room-agent-content"><span class="room-agent-primary"><strong>Gamma</strong><span class="room-agent-state"></span></span><span class="room-agent-secondary"><span></span></span></span></button></div>
              </div>
            </div>
            <nav class="inner-panel-tabs room-hidden" aria-label="Room hidden agents"><button type="button" class="nav-row nav-row-primary room-hidden-trigger" data-action="view-hidden" aria-label="Hidden">${iconSvg}<span>Hidden</span></button></nav>
          </aside>
          <div class="room-canvas"></div>
          <footer class="app-kernel-footer room-window-footer">
            <div class="room-footer-context">
              <span class="room-footer-field" data-room-project>work</span>
              <span class="room-footer-field" data-room-name>design_review_room</span>
              <span class="room-footer-field" data-room-kernel>studio-box</span>
            </div>
            <div class="room-footer-panes">
              <button type="button" class="pane-action room-footer-step" data-action="room-panes-previous" aria-label="Previous">&lt;</button>
              <div class="room-minimap"></div>
              <button type="button" class="pane-action room-footer-step" data-action="room-panes-next" aria-label="Next">&gt;</button>
            </div>
            <button type="button" class="pane-action" aria-label="Overview">O</button>
            <button type="button" class="pane-action" aria-label="Room settings">S</button>
          </footer>
        </div>
      </div>
    </div></div></body></html>`

  const page = await browser.newPage({ viewport: { width: 390, height: 844 } })
  await page.setContent(roomHtml(390, 844))
  const geom = await page.evaluate(() => {
    const centerX = el => { const r = el.getBoundingClientRect(); return r.left + r.width / 2 }
    const rail = document.querySelector(".room-panel")
    const head = rail.querySelector(".inner-panel-head")
    const expand = head.querySelector('[data-action="toggle-room-panel"]')
    const expandIcon = expand.querySelector(".icon")
    const firstTab = rail.querySelector(".inner-panel-tabs .nav-row")
    const footer = document.querySelector(".room-window-footer")
    const rr = rail.getBoundingClientRect()
    const borderRight = parseFloat(getComputedStyle(rail).borderRightWidth) || 0
    const railInnerCenterX = rr.left + (rr.width - borderRight) / 2
    const hr = head.getBoundingClientRect()
    const er = expand.getBoundingClientRect()
    const tr = firstTab.getBoundingClientRect()
    const fr = footer.getBoundingClientRect()
    const topHit = document.elementFromPoint(er.left + er.width / 2, er.top + 2)
    const bottomHit = document.elementFromPoint(er.left + er.width / 2, er.bottom - 2)
    const proj = document.querySelector("[data-room-project]")
    const kern = document.querySelector("[data-room-kernel]")
    const railBtns = [...rail.querySelectorAll(".inner-panel-tabs .nav-row, .room-hidden > .nav-row")].map(b => {
      const r = b.getBoundingClientRect()
      const icon = b.querySelector(".icon")
      const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2)
      return {
        label: b.getAttribute("aria-label"),
        w: Math.round(r.width),
        h: Math.round(r.height),
        btnCenterX: centerX(b),
        iconCenterX: icon ? centerX(icon) : null,
        insideRail: r.left >= rr.left - 0.5 && r.right <= rr.right + 0.5,
        hittable: b.contains(hit),
      }
    })
    const agentRows = [...rail.querySelectorAll(".room-agent-row")].map(b => {
      const r = b.getBoundingClientRect()
      const initial = b.querySelector(".compact-item-initial")
      return {
        label: b.getAttribute("aria-label"),
        w: Math.round(r.width),
        h: Math.round(r.height),
        btnCenterX: centerX(b),
        initialCenterX: centerX(initial),
        insideRail: r.left >= rr.left - 0.5 && r.right <= rr.right + 0.5,
      }
    })
    const footerBtns = [...footer.querySelectorAll("button")].map(b => {
      const r = b.getBoundingClientRect()
      return {
        label: b.getAttribute("aria-label"),
        w: Math.round(r.width),
        h: Math.round(r.height),
        insideFooter: r.top >= fr.top - 0.5 && r.bottom <= fr.bottom + 0.5,
      }
    })
    return {
      railW: Math.round(rr.width),
      railInnerCenterX,
      headH: Math.round(hr.height),
      expandW: Math.round(er.width),
      expandH: Math.round(er.height),
      expandBtnCenterX: centerX(expand),
      expandIconCenterX: centerX(expandIcon),
      insideRailTop: er.top >= rr.top - 0.5,
      insideHead: er.top >= hr.top - 0.5 && er.bottom <= hr.bottom + 0.5 && er.left >= hr.left - 0.5 && er.right <= hr.right + 0.5,
      aboveFirstTab: hr.bottom <= tr.top + 0.5 && er.bottom <= tr.top + 0.5,
      topHitIsExpand: expand.contains(topHit),
      bottomHitIsExpand: expand.contains(bottomHit),
      kernDisplay: getComputedStyle(kern).display,
      projClipped: proj.scrollWidth > proj.clientWidth + 1,
      railBtns,
      agentRows,
      footerBtns,
    }
  })
  assert.ok(geom.railW >= 53, `collapsed phone rail must widen for 44px buttons + border/padding, got ${geom.railW}`)
  assert.ok(geom.headH >= 44, `collapsed .inner-panel-head must be >= 44px, got ${geom.headH}`)
  assert.ok(geom.expandW >= 44 && geom.expandH >= 44, `Expand button must be >= 44x44, got ${geom.expandW}x${geom.expandH}`)
  assert.equal(geom.insideRailTop, true, "Expand button top must not be clipped by .inner-panel")
  assert.equal(geom.insideHead, true, "Expand button must fit completely inside .inner-panel-head")
  assert.equal(geom.aboveFirstTab, true, "Collapsed header and Expand button must not overlap the first nav row")
  assert.equal(geom.topHitIsExpand, true, "top edge of 44px Expand button must be hittable")
  assert.equal(geom.bottomHitIsExpand, true, "bottom edge of 44px Expand button must be hittable")
  assert.ok(Math.abs(geom.expandBtnCenterX - geom.railInnerCenterX) <= 0.5, `Expand button center (${geom.expandBtnCenterX}) must match rail center (${geom.railInnerCenterX})`)
  assert.ok(Math.abs(geom.expandIconCenterX - geom.railInnerCenterX) <= 0.5, `Expand icon center (${geom.expandIconCenterX}) must match rail center (${geom.railInnerCenterX})`)
  for (const btn of geom.railBtns) {
    assert.ok(btn.w >= 44 && btn.h >= 44, `collapsed rail button ${btn.label} must be >= 44x44, got ${btn.w}x${btn.h}`)
    assert.equal(btn.insideRail, true, `collapsed rail button ${btn.label} must fit horizontally inside .room-panel`)
    assert.equal(btn.hittable, true, `collapsed rail button ${btn.label} must be hittable at its center`)
    assert.ok(Math.abs(btn.btnCenterX - geom.railInnerCenterX) <= 0.5, `rail button ${btn.label} center (${btn.btnCenterX}) must match rail center (${geom.railInnerCenterX})`)
    assert.ok(Math.abs(btn.iconCenterX - geom.railInnerCenterX) <= 0.5, `rail icon ${btn.label} center (${btn.iconCenterX}) must match rail center (${geom.railInnerCenterX})`)
  }
  for (const row of geom.agentRows) {
    assert.ok(row.w >= 44 && row.h >= 44, `collapsed agent row ${row.label} must be >= 44x44, got ${row.w}x${row.h}`)
    assert.equal(row.insideRail, true, `collapsed agent row ${row.label} must fit horizontally inside .room-panel`)
    assert.ok(Math.abs(row.btnCenterX - geom.railInnerCenterX) <= 0.5, `agent row ${row.label} center (${row.btnCenterX}) must match rail center (${geom.railInnerCenterX})`)
    assert.ok(Math.abs(row.initialCenterX - geom.railInnerCenterX) <= 0.5, `agent initial ${row.label} center (${row.initialCenterX}) must match rail center (${geom.railInnerCenterX})`)
  }
  assert.equal(geom.kernDisplay, "none", "redundant [data-room-kernel] must be hidden in 390px Room footer")
  assert.equal(geom.projClipped, false, "[data-room-project] must not be clipped in 390px Room footer")
  for (const btn of geom.footerBtns) {
    assert.ok(btn.w >= 44 && btn.h >= 44, `footer button ${btn.label} must be >= 44x44, got ${btn.w}x${btn.h}`)
    assert.equal(btn.insideFooter, true, `footer button ${btn.label} must fit vertically inside .room-window-footer`)
  }

  // Desktop (1440px) stays unchanged: 42px collapsed rail and visible kernel field in footer.
  const desktopPage = await browser.newPage({ viewport: { width: 1440, height: 900 } })
  await desktopPage.setContent(roomHtml(1440, 900))
  const desktop = await desktopPage.evaluate(() => {
    const shell = document.querySelector(".room-shell")
    const kern = document.querySelector("[data-room-kernel]")
    const expand = document.querySelector('[data-action="toggle-room-panel"]')
    return {
      col0: Math.round(parseFloat(getComputedStyle(shell).gridTemplateColumns.split(" ")[0])),
      expandW: Math.round(expand.getBoundingClientRect().width),
      kernDisplay: getComputedStyle(kern).display,
    }
  })
  assert.equal(desktop.col0, 42, `desktop collapsed rail column must remain 42px, got ${desktop.col0}`)
  assert.equal(desktop.expandW, 24, `desktop collapsed Expand button must remain 24px, got ${desktop.expandW}`)
  assert.notEqual(desktop.kernDisplay, "none", "desktop Room footer must keep [data-room-kernel] visible")
})
