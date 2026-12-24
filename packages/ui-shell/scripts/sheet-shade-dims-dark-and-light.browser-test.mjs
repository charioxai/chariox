// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1767: sheet/overlay veils must use the shared --sheet-shade token and dim the page behind them
// in both light and dark themes (never brightening dark themes via --ink).
import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const pw = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const chromium = pw.chromium ?? pw.default?.chromium
const src = relative => fileURLToPath(new URL(relative, import.meta.url))

const bundle = await build({
  stdin: {
    contents: `
      import { builtInLook } from ${JSON.stringify(src('../../terminal-os-model/src/person-look.ts'))}
      import { themeDeclarations } from ${JSON.stringify(src('../../terminal-os-model/src/tokens/theme-document.ts'))}
      import { builtInThemes } from ${JSON.stringify(src('../../terminal-os-model/src/themes/built-in.ts'))}
      import { terminalOsStyles } from ${JSON.stringify(src('../src/terminal-os/styles.ts'))}
      import { overviewStyles } from ${JSON.stringify(src('../src/terminal-os/overview-styles.ts'))}
      import { appearanceStyles } from ${JSON.stringify(src('../src/terminal-os/appearance/appearance-styles.ts'))}
      import { phoneQuickStyles } from ${JSON.stringify(src('../src/terminal-os/phone-quick-styles.ts'))}
      import { phoneWorkSheetStyles } from ${JSON.stringify(src('../src/terminal-os/phone-work-sheet-styles.ts'))}
      window.Row1767 = {
        builtInLook, themeDeclarations, builtInThemes,
        styles: [terminalOsStyles, overviewStyles, appearanceStyles, phoneQuickStyles, phoneWorkSheetStyles].join('\\n'),
      }
    `,
    resolveDir: src('..'),
    loader: 'ts',
  },
  bundle: true,
  format: 'iife',
  define: { 'import.meta.url': '"https://viewer.invalid/bundle.js"' },
  write: false,
})

async function meanBrightness(page) {
  const png = await page.screenshot({ type: 'png' })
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
    let sum = 0
    for (let i = 0; i < d.length; i += 4) sum += 0.299 * d[i] + 0.587 * d[i + 1] + 0.114 * d[i + 2]
    return Number((sum / (d.length / 4) / 2.55).toFixed(2))
  }, png.toString('base64'))
}

test('sheet and overlay veils strictly dim the page in both light and dark Chariox themes at 1440px and 390px', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const evidenceDir = process.env.ROW1767_EVIDENCE_DIR
  const tag = process.env.ROW1767_TAG ?? 'after'
  if (evidenceDir) fs.mkdirSync(evidenceDir, { recursive: true })

  // Five veil places:
  // 1. sheet-shade (.phone-menu-scrim / material-styles.ts --sheet-shade)
  // 2. appearance-scrim (.appearance-phone-scrim / appearance-styles.ts)
  // 3. overview-overlay (.window-list-overlay / overview-styles.ts + workflow-styles.ts)
  // 4. phone-quick (dialog.phone-quick::backdrop / phone-quick-styles.ts)
  // 5. agent-picker-scrim (shared --sheet-shade consumer matching o#3773)
  const cases = [
    { name: 'sheet-shade', widths: [['1440', { width: 1440, height: 900 }], ['390', { width: 390, height: 844 }]] },
    { name: 'appearance-scrim', widths: [['390', { width: 390, height: 844 }]] },
    { name: 'overview-overlay', widths: [['1440', { width: 1440, height: 900 }], ['390', { width: 390, height: 844 }]] },
    { name: 'phone-quick', widths: [['390', { width: 390, height: 844 }]] },
    { name: 'agent-picker-scrim', widths: [['1440', { width: 1440, height: 900 }], ['390', { width: 390, height: 844 }]] },
  ]

  const failures = []
  const measurements = []
  for (const themeId of ['original', 'catppuccin-mocha']) {
    const mode = themeId === 'original' ? 'light' : 'dark'
    for (const c of cases) {
      for (const [wLabel, viewport] of c.widths) {
        const page = await browser.newPage({ viewport, deviceScaleFactor: 1 })
        await page.route('**/*', r => r.request().url() === 'https://viewer.invalid/'
          ? r.fulfill({ contentType: 'text/html', body: '<!doctype html><html><body style="margin:0"><div id="host" class="terminal-os" data-look="opal"><div class="shell variant-a" style="position:fixed;inset:0;background:var(--desktop);padding:24px"><div style="padding:20px;border:var(--rule);border-radius:12px;background:var(--panel);color:var(--ink)"><h2 style="margin:0 0 8px">Workspace</h2><p style="margin:0">Background content under sheet veil.</p></div></div></div></body></html>' })
          : r.abort())
        await page.goto('https://viewer.invalid/')
        await page.addScriptTag({ content: bundle.outputFiles[0].text })
        await page.evaluate(id => {
          const { builtInThemes, themeDeclarations, styles } = window.Row1767
          const theme = builtInThemes.find(entry => entry.id === id)
          const st = document.createElement('style')
          st.textContent = styles.replace(/@font-face\s*\{[^}]*\}/g, '') + '\n.terminal-os .agent-picker-scrim-demo { position: fixed; inset: 0; z-index: 60; background: var(--sheet-shade); }'
          document.head.append(st)
          const host = document.getElementById('host')
          document.documentElement.dataset.theme = theme.base
          host.style.colorScheme = theme.base
          for (const [name, value] of themeDeclarations(theme)) host.style.setProperty(`--${name}`, value)
        }, themeId)

        const withoutVeil = await meanBrightness(page)

        await page.evaluate(kind => {
          const host = document.getElementById('host')
          const shell = host.querySelector('.shell')
          if (kind === 'sheet-shade') {
            const el = document.createElement('div')
            el.className = 'phone-menu-scrim'
            el.style.cssText = 'position:fixed;inset:0;z-index:60;background:var(--sheet-shade)'
            shell.append(el)
          } else if (kind === 'appearance-scrim') {
            const el = document.createElement('div')
            el.className = 'appearance-phone-scrim'
            host.append(el)
          } else if (kind === 'overview-overlay') {
            const el = document.createElement('div')
            el.className = 'window-list-overlay'
            el.style.cssText = 'position:fixed;inset:0;z-index:60'
            host.append(el)
          } else if (kind === 'phone-quick') {
            const dlg = document.createElement('dialog')
            dlg.className = 'phone-quick'
            host.append(dlg)
            dlg.showModal()
          } else if (kind === 'agent-picker-scrim') {
            const el = document.createElement('div')
            el.className = 'agent-picker-scrim-demo'
            host.append(el)
          }
        }, c.name)

        // Wait past @starting-style opacity transitions (phone-menu-scrim and dialog.phone-quick::backdrop)
        // so we measure and screenshot the settled veil state.
        await page.waitForTimeout(250)

        const withVeil = await meanBrightness(page)
        measurements.push(`${mode} ${wLabel}px ${c.name}: ${withoutVeil} -> ${withVeil}`)
        if (evidenceDir) {
          await page.screenshot({ path: path.join(evidenceDir, `${tag}-${mode}-${wLabel}-${c.name}.png`) })
        }

        if (!(withVeil < withoutVeil)) {
          failures.push(`${mode} ${wLabel}px ${c.name}: veil did not dim (without=${withoutVeil}, with=${withVeil})`)
        }
        if (mode === 'dark' && (withoutVeil > 35 || withVeil > 35)) {
          failures.push(`dark ${wLabel}px ${c.name}: brightness exceeded 35 (without=${withoutVeil}, with=${withVeil})`)
        }
        await page.close()
      }
    }
  }
  console.log(`ROW1767_${tag.toUpperCase()}:\n${measurements.join('\n')}`)
  assert.deepEqual(failures, [], `Row 1767 veil checks failed:\n${failures.join('\n')}`)
})
