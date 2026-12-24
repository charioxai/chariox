// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1778: one-colour App icons (Calendar, Mail, monochrome dark SVGs) must inherit theme
// colours in both light and dark Chariox themes across Dock, Start, Settings, Window Tab/Title,
// Notices, and Store, while multi-colour App icons keep their original colours untouched.
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const pw = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const chromium = pw.chromium ?? pw.default?.chromium
const src = relative => fileURLToPath(new URL(relative, import.meta.url))

const toSvgDataUrl = svg => `data:image/svg+xml;base64,${Buffer.from(svg, 'utf8').toString('base64')}`
const calendarSvg = toSvgDataUrl(fs.readFileSync(src('../../../apps/calendar/ui/icon.svg'), 'utf8'))
const mailSvg = toSvgDataUrl(fs.readFileSync(src('../../../apps/mail/ui/icon.svg'), 'utf8'))
const darkMonoSvg = toSvgDataUrl(
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#111111" stroke-width="2"><circle cx="12" cy="12" r="8"/><path d="M12 7v5l3 2"/></svg>',
)
const filledMonoSvg = toSvgDataUrl(
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect x="4" y="4" width="16" height="16" rx="3"/></svg>',
)
const todoColorSvg = toSvgDataUrl(
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect x="2" y="2" width="20" height="20" rx="5" fill="#2563eb"/><path d="M7 12.5l3 3 7-7" fill="none" stroke="#ffffff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/></svg>',
)

const bundle = await build({
  stdin: {
    contents: `
      import React from 'react'
      import { createRoot } from 'react-dom/client'
      import { themeDeclarations } from ${JSON.stringify(src('../../terminal-os-model/src/tokens/theme-document.ts'))}
      import { builtInThemes } from ${JSON.stringify(src('../../terminal-os-model/src/themes/built-in.ts'))}
      import { terminalOsStyles } from ${JSON.stringify(src('../src/terminal-os/styles.ts'))}
      import { InstalledAppIcon } from ${JSON.stringify(src('../src/terminal-os/dock.tsx'))}
      import { AppIconArtwork } from ${JSON.stringify(src('../src/terminal-os/app-icon.tsx'))}
      import { appViewStyles } from ${JSON.stringify(src('../src/terminal-os/programs/app-view-styles.ts'))}
      import { WindowAppIcons, WindowIcon } from ${JSON.stringify(src('../src/terminal-os/window-icon.tsx'))}
      import { OriginBadge } from ${JSON.stringify(src('../src/terminal-os/notification-center/origin-badge.tsx'))}
      import { vectorPaintElement, vectorPaintAttributes } from ${JSON.stringify(src('../src/screenshot/dom-vector-paint.ts'))}

      window.Row1778 = {
        React, createRoot, themeDeclarations, builtInThemes,
        terminalOsStyles: terminalOsStyles + '\\n' + appViewStyles,
        InstalledAppIcon, AppIconArtwork, WindowAppIcons, WindowIcon, OriginBadge,
        vectorPaintElement, vectorPaintAttributes,
      }
    `,
    resolveDir: src('..'),
    loader: 'tsx',
  },
  bundle: true,
  format: 'iife',
  define: { 'import.meta.url': '"https://viewer.invalid/bundle.js"' },
  write: false,
})

async function sampleBoxPixels(page, selector) {
  const box = await page.locator(selector).boundingBox()
  assert.ok(box && box.width > 4 && box.height > 4, `expected visible bounding box for ${selector}`)
  const clip = {
    x: Math.floor(box.x),
    y: Math.floor(box.y),
    width: Math.max(1, Math.ceil(box.width)),
    height: Math.max(1, Math.ceil(box.height)),
  }
  const png = await page.screenshot({ type: 'png', clip })
  return page.evaluate(async b64 => {
    const bin = atob(b64)
    const bytes = new Uint8Array(bin.length)
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
    const bmp = await createImageBitmap(new Blob([bytes], { type: 'image/png' }))
    const c = document.createElement('canvas')
    c.width = bmp.width; c.height = bmp.height
    const ctx = c.getContext('2d')
    ctx.drawImage(bmp, 0, 0)
    bmp.close()
    const d = ctx.getImageData(0, 0, c.width, c.height).data
    let brightCount = 0
    let darkCount = 0
    let blueCount = 0
    let totalLum = 0
    const pixels = d.length / 4
    for (let i = 0; i < d.length; i += 4) {
      const r = d[i], g = d[i + 1], b = d[i + 2]
      const lum = 0.299 * r + 0.587 * g + 0.114 * b
      totalLum += lum
      if (lum > 115) brightCount++
      if (lum < 45) darkCount++
      if (b - r > 70 && b > 140) blueCount++
    }
    return {
      pixels,
      meanLum: Number((totalLum / pixels).toFixed(1)),
      brightCount,
      darkCount,
      blueCount,
    }
  }, png.toString('base64'))
}

test('one-colour App icons adopt light and dark theme colours across shell places while multi-colour icons stay intact', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())

  const evidenceDir = process.env.ROW1778_EVIDENCE_DIR
  const tag = process.env.ROW1778_TAG ?? 'after'
  if (evidenceDir) fs.mkdirSync(evidenceDir, { recursive: true })

  const icons = { calendarSvg, mailSvg, darkMonoSvg, filledMonoSvg, todoColorSvg }
  const viewports = [
    ['1440', { width: 1440, height: 900 }],
    ['390', { width: 390, height: 844 }],
  ]
  const failures = []
  const logs = []

  for (const themeId of ['original', 'catppuccin-mocha']) {
    const mode = themeId === 'original' ? 'light' : 'dark'
    for (const [wLabel, viewport] of viewports) {
      const page = await browser.newPage({ viewport, deviceScaleFactor: 1 })
      await page.route('**/*', r => r.request().url() === 'https://viewer.invalid/'
        ? r.fulfill({ contentType: 'text/html', body: '<!doctype html><html><body style="margin:0"><div id="host" class="terminal-os" data-look="opal"><div id="mount" class="shell variant-a" style="position:fixed;inset:0;background:var(--desktop);padding:24px;color:var(--ink)"></div></div></body></html>' })
        : r.abort())
      await page.goto('https://viewer.invalid/')
      await page.addScriptTag({ content: bundle.outputFiles[0].text })

      await page.evaluate(({ id, icons }) => {
        const {
          React, createRoot, builtInThemes, themeDeclarations, terminalOsStyles,
          InstalledAppIcon, AppIconArtwork, WindowAppIcons, WindowIcon, OriginBadge,
        } = window.Row1778
        const theme = builtInThemes.find(entry => entry.id === id)
        const st = document.createElement('style')
        st.textContent = terminalOsStyles.replace(/@font-face\s*\{[^}]*\}/g, '')
        document.head.append(st)
        const host = document.getElementById('host')
        document.documentElement.dataset.theme = theme.base
        host.style.colorScheme = theme.base
        for (const [name, value] of themeDeclarations(theme)) host.style.setProperty(`--${name}`, value)

        // Generate a dark transparent monochrome PNG (black square on transparent background).
        const pngCanvas = document.createElement('canvas')
        pngCanvas.width = 32; pngCanvas.height = 32
        const pctx = pngCanvas.getContext('2d')
        pctx.fillStyle = '#111111'
        pctx.fillRect(6, 6, 20, 20)
        const monoPng = pngCanvas.toDataURL('image/png')

        const iconMap = new Map([
          ['k1:cal', icons.calendarSvg],
          ['k1:mail', icons.mailSvg],
          ['k1:filled', icons.filledMonoSvg],
          ['k1:todo', icons.todoColorSvg],
        ])
        const h = React.createElement
        const calTab = { id: 't-cal', kind: 'app-view', title: 'Calendar', kernel: 'k1', installationId: 'cal' }
        const mailTab = { id: 't-mail', kind: 'app-view', title: 'Mail', kernel: 'k1', installationId: 'mail' }
        const filledTab = { id: 't-filled', kind: 'app-view', title: 'Filled', kernel: 'k1', installationId: 'filled' }
        const todoTab = { id: 't-todo', kind: 'app-view', title: 'Todo', kernel: 'k1', installationId: 'todo' }

        const root = createRoot(document.getElementById('mount'))
        root.render(
          h(WindowAppIcons.Provider, { value: iconMap },
            h('div', { style: { display: 'grid', gap: '20px', maxWidth: '520px' } },
              h('div', { style: { display: 'flex', gap: '16px', flexWrap: 'wrap', alignItems: 'center' } },
                h('div', { 'data-probe': 'dock-calendar' }, h(InstalledAppIcon, { icon: icons.calendarSvg })),
                h('div', { 'data-probe': 'dock-mail' }, h(InstalledAppIcon, { icon: icons.mailSvg })),
                h('div', { 'data-probe': 'dock-mono-hex' }, h(InstalledAppIcon, { icon: icons.darkMonoSvg })),
                h('div', { 'data-probe': 'dock-todo-color' }, h(InstalledAppIcon, { icon: icons.todoColorSvg })),
                h('div', { 'data-probe': 'settings-calendar' }, h(InstalledAppIcon, { icon: icons.calendarSvg, compact: true })),
                h('div', { className: 'dock', style: { position: 'static', display: 'inline-flex', padding: 0, border: 0, background: 'transparent' } },
                  h('div', { 'data-probe': 'rail-dock-calendar' }, h(InstalledAppIcon, { icon: icons.calendarSvg })),
                ),
              ),
              h('div', { style: { display: 'flex', gap: '14px', flexWrap: 'wrap', alignItems: 'center', padding: '12px', borderRadius: '10px', background: 'var(--panel)', border: 'var(--rule)' } },
                h('span', { className: 'window-kind', 'data-probe': 'title-calendar' }, h(WindowIcon, { tab: calTab })),
                h('span', { className: 'window-tab-icon', 'data-probe': 'tab-mail' }, h(WindowIcon, { tab: mailTab })),
                h('span', { className: 'window-kind', 'data-probe': 'title-filled-mono' }, h(WindowIcon, { tab: filledTab })),
                h('span', { className: 'window-kind', 'data-probe': 'title-todo-color' }, h(WindowIcon, { tab: todoTab })),
                h('span', { 'data-probe': 'notice-calendar' }, h(OriginBadge, {
                  origin: { kind: 'app', label: 'Calendar', appId: 'com.chariox.calendar', appName: 'Calendar', agentId: null, agentName: null, roomTitle: null, itemTarget: null },
                  appIcon: icons.calendarSvg,
                  showMachine: false,
                })),
              ),
              h('div', { className: 'workspace-app-view', style: { display: 'flex', height: '56px', gap: '14px', alignItems: 'center' } },
                h('span', { className: 'app-view-placeholder-icon', style: { width: '48px', height: '48px' }, 'data-probe': 'placeholder-mono-png' }, h(AppIconArtwork, { src: monoPng })),
              ),
            ),
          ),
        )
      }, { id: themeId, icons })

      await page.waitForTimeout(250)

      if (evidenceDir) {
        await page.screenshot({ path: path.join(evidenceDir, `${tag}-${mode}-${wLabel}-app-icons.png`) })
      }

      const calDock = await sampleBoxPixels(page, '[data-probe="dock-calendar"] .desktop-app-icon')
      const mailDock = await sampleBoxPixels(page, '[data-probe="dock-mail"] .desktop-app-icon')
      const hexDock = await sampleBoxPixels(page, '[data-probe="dock-mono-hex"] .desktop-app-icon')
      const todoDock = await sampleBoxPixels(page, '[data-probe="dock-todo-color"] .desktop-app-icon')
      const calTitle = await sampleBoxPixels(page, '[data-probe="title-calendar"]')
      const mailTab = await sampleBoxPixels(page, '[data-probe="tab-mail"]')
      const filledTitle = await sampleBoxPixels(page, '[data-probe="title-filled-mono"]')
      const todoTitle = await sampleBoxPixels(page, '[data-probe="title-todo-color"]')
      const pngPlaceholder = await sampleBoxPixels(page, '[data-probe="placeholder-mono-png"]')

      const styleCheck = await page.evaluate(() => {
        const filledSvg = document.querySelector('[data-probe="title-filled-mono"] svg')
        const filledFill = filledSvg ? getComputedStyle(filledSvg).fill : null
        const pngBox = document.querySelector('[data-probe="placeholder-mono-png"]')
        const pngImg = pngBox?.querySelector('img')
        const pngBg = pngBox ? getComputedStyle(pngBox).backgroundColor : null
        const desktopCal = document.querySelector('[data-probe="dock-calendar"] .app-icon-monochrome')?.getBoundingClientRect()
        const settingsCal = document.querySelector('[data-probe="settings-calendar"] .app-icon-monochrome')?.getBoundingClientRect()
        const railCal = document.querySelector('[data-probe="rail-dock-calendar"] .app-icon-monochrome')?.getBoundingClientRect()
        return {
          filledFill,
          pngRasterClass: pngImg?.classList.contains('app-icon-monochrome-raster') ?? false,
          pngBg,
          desktopCalSize: desktopCal ? Math.round(desktopCal.width) : null,
          settingsCalSize: settingsCal ? Math.round(settingsCal.width) : null,
          railCalSize: railCal ? Math.round(railCal.width) : null,
        }
      })

      // Verify every inline SVG passes dom-vector-paint capture policy.
      const vectorCheck = await page.evaluate(() => {
        const { vectorPaintElement, vectorPaintAttributes } = window.Row1778
        const svgs = [...document.querySelectorAll('svg.app-icon-monochrome')]
        for (const svg of svgs) {
          for (const el of [svg, ...svg.querySelectorAll('*')]) {
            if (!vectorPaintElement(el.namespaceURI, el.tagName)) return `disallowed element ${el.tagName}`
            vectorPaintAttributes(el)
          }
        }
        return { count: svgs.length }
      })

      logs.push(
        `${mode} ${wLabel}px: dockCal(bright=${calDock.brightCount},dark=${calDock.darkCount}) dockMail(bright=${mailDock.brightCount},dark=${mailDock.darkCount}) dockHex(bright=${hexDock.brightCount},dark=${hexDock.darkCount}) titleCal(bright=${calTitle.brightCount},dark=${calTitle.darkCount}) tabMail(bright=${mailTab.brightCount}) dockTodo(blue=${todoDock.blueCount}) titleTodo(blue=${todoTitle.blueCount}) svgs=${JSON.stringify(vectorCheck)}`,
      )

      if (typeof vectorCheck === 'string') {
        failures.push(`${mode} ${wLabel}px: dom-vector-paint rejected monochrome SVG: ${vectorCheck}`)
      }
      if (styleCheck.desktopCalSize !== 31 || styleCheck.settingsCalSize !== 18 || styleCheck.railCalSize !== 19) {
        failures.push(`${mode} ${wLabel}px: monochrome app icon sizes should match neighbouring built-in icons (31/18/19), got ${styleCheck.desktopCalSize}/${styleCheck.settingsCalSize}/${styleCheck.railCalSize}`)
      }
      if (todoDock.blueCount < 40 || todoTitle.blueCount < 20) {
        failures.push(`${mode} ${wLabel}px: multi-colour Todo icon lost its blue colour (dock=${todoDock.blueCount}, title=${todoTitle.blueCount})`)
      }
      if (mode === 'dark') {
        if (calDock.brightCount < 40) failures.push(`dark ${wLabel}px: dock Calendar icon too dark (bright=${calDock.brightCount})`)
        if (mailDock.brightCount < 30) failures.push(`dark ${wLabel}px: dock Mail icon too dark (bright=${mailDock.brightCount})`)
        if (hexDock.brightCount < 30) failures.push(`dark ${wLabel}px: dock #111 monochrome icon too dark (bright=${hexDock.brightCount})`)
        if (calTitle.brightCount < 15) failures.push(`dark ${wLabel}px: window-title Calendar icon too dark (bright=${calTitle.brightCount})`)
        if (mailTab.brightCount < 10) failures.push(`dark ${wLabel}px: window-tab Mail icon too dark (bright=${mailTab.brightCount})`)
        if (filledTitle.brightCount < 100 || styleCheck.filledFill === 'none') {
          failures.push(`dark ${wLabel}px: filled monochrome WindowIcon lost solid fill (bright=${filledTitle.brightCount}, fill=${styleCheck.filledFill})`)
        }
        if (!styleCheck.pngRasterClass || pngPlaceholder.darkCount < 100 || pngPlaceholder.brightCount < 100) {
          failures.push(`dark ${wLabel}px: monochrome PNG placeholder lost contrast (class=${styleCheck.pngRasterClass}, bg=${styleCheck.pngBg}, dark=${pngPlaceholder.darkCount}, bright=${pngPlaceholder.brightCount})`)
        }
      } else {
        if (calDock.darkCount < 30) failures.push(`light ${wLabel}px: dock Calendar icon lacks dark contrast (dark=${calDock.darkCount})`)
        if (mailDock.darkCount < 20) failures.push(`light ${wLabel}px: dock Mail icon lacks dark contrast (dark=${mailDock.darkCount})`)
      }

      await page.close()
    }
  }

  console.log(`ROW1778_${tag.toUpperCase()}:\n${logs.join('\n')}`)
  assert.deepEqual(failures, [], `Row 1778 app icon checks failed:\n${failures.join('\n')}`)
})
