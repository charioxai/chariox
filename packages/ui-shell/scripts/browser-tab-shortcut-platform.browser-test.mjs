// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 Row 1449: browserTabShortcut uses Cmd on macOS and Ctrl on non-Mac for
// new/close tab shortcuts so Ctrl+W/Ctrl+T on macOS and Meta+W/Meta+T on Linux/Windows stay with the page/OS.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel-browser/tab-strip-keys.ts')],
  bundle: true, format: 'iife', globalName: 'TabKeys', write: false,
})

test('MP-08/MP-10 Row 1449: browserTabShortcut scopes T/W shortcuts to platform primary modifier', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE,
    headless: true,
    args: ['--disable-dev-shm-usage'],
  })
  t.after(() => browser.close())
  const page = await browser.newPage({ viewport: { width: 400, height: 300 }, deviceScaleFactor: 1 })
  await page.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div>ok</div>' })
    : route.abort())
  await page.goto('https://viewer.invalid/')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })

  const out = await page.evaluate(() => {
    const runFor = platform => {
      Object.defineProperty(navigator, 'platform', { value: platform, configurable: true })
      const ev = (key, mods = {}) => TabKeys.browserTabShortcut({
        key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...mods,
      })
      return {
        ctrlT: ev('t', { ctrlKey: true }),
        ctrlW: ev('w', { ctrlKey: true }),
        metaT: ev('t', { metaKey: true }),
        metaW: ev('w', { metaKey: true }),
        bothT: ev('t', { ctrlKey: true, metaKey: true }),
        bothW: ev('w', { ctrlKey: true, metaKey: true }),
        ctrlTab: ev('Tab', { ctrlKey: true }),
        ctrlShiftTab: ev('Tab', { ctrlKey: true, shiftKey: true }),
      }
    }
    return { mac: runFor('MacIntel'), linux: runFor('Linux x86_64') }
  })

  assert.deepEqual(out.mac, {
    ctrlT: null,
    ctrlW: null,
    metaT: 'new',
    metaW: 'close',
    bothT: null,
    bothW: null,
    ctrlTab: 'next',
    ctrlShiftTab: 'prev',
  })
  assert.deepEqual(out.linux, {
    ctrlT: 'new',
    ctrlW: 'close',
    metaT: null,
    metaW: null,
    bothT: null,
    bothW: null,
    ctrlTab: 'next',
    ctrlShiftTab: 'prev',
  })
})
