// SPDX-License-Identifier: AGPL-3.0-only
// Row 1557 (#443): page shortcuts (Ctrl+B, Ctrl+I, Ctrl+U, Ctrl+Shift+X, Ctrl+/, etc.,
// and Cmd equivalents on macOS) reach the mirrored web page and format a web editor,
// while Chariox's own shortcuts, browser-reserved chords, and native clipboard/selection stay untouched.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'
import { Mirror2 } from '../../../apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2.mjs'
import { inputHostTab } from '../../../apps/kernel/slice-linux-docker/docker/kernel-browser-input.mjs'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel/browser-mirror2.ts')],
  alias: { '@chariox/kernel-transport': src('../../kernel-transport/src') },
  bundle: true, format: 'iife', globalName: 'Mirror', write: false,
})

test('Row 1557 (#443): page shortcuts reach a real web editor while Chariox and browser-reserved shortcuts stay untouched', async t => {
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_EXECUTABLE ?? '/usr/bin/google-chrome',
    headless: true,
    args: ['--disable-dev-shm-usage', '--no-sandbox'],
  })
  t.after(() => browser.close())

  // 1. Viewer page hosting attachBrowserMirror2 with a mirrored contenteditable editor.
  const viewerPage = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await viewerPage.route('**/*', route => route.request().url() === 'https://viewer.invalid/'
    ? route.fulfill({ contentType: 'text/html', body: '<!doctype html><div id="pane"></div>' })
    : route.abort())
  await viewerPage.goto('https://viewer.invalid/')
  await viewerPage.addScriptTag({ content: bundle.outputFiles[0].text })

  const viewerOut = await viewerPage.evaluate(async () => {
    const runPlatform = async platform => {
      Object.defineProperty(navigator, 'platform', { value: platform, configurable: true })
      const root = document.querySelector('#pane')
      root.innerHTML = ''
      const pane = document.createElement('div')
      root.append(pane)
      const sent = []
      const tabShortcuts = []
      const historyShortcuts = []
      pane.addEventListener('kernel-browser-tab-shortcut', e => tabShortcuts.push(e.detail))
      pane.addEventListener('kernel-browser-history', e => historyShortcuts.push(e.detail))

      let servedReset = false
      let failedWith = null
      const transport = {
        protocolVersion: 550,
        async request(req) {
          const cmd = req.KernelBrowser.command
          if (cmd.op === 'mirror_subscribe') return { KernelBrowser: { result: { subscription_id: 's1', font_requirements: false } } }
          if (cmd.op === 'mirror_next') {
            if (!servedReset) {
              servedReset = true
              return {
                KernelBrowser: {
                  result: {
                    wire: 2, subscription_id: 's1', tab_id: 't1', generation: 1, document_id: 'd1',
                    css_width: 800, css_height: 600, device_scale_factor: 1,
                    scroll: [0, 0], focused: 'n5', selection: null, resources: [], tiles: [],
                    base_sequence: null, sequence: 1, reset: true, snapshot_complete: true, root: 'n1', page_wheel: false,
                    nodes: [
                      [1, 0, 1],
                      [1, 1, 'html'],
                      [1, 1, 'head'],
                      [1, 2, 'body'],
                      [1, 1, 'div', { id: 'ed', contenteditable: 'true' }],
                      [1, 1, 0, 'hello world'],
                    ],
                  },
                },
              }
            }
            return new Promise(() => {})
          }
          if (cmd.op === 'mirror_input') {
            sent.push(cmd.action)
            return { KernelBrowser: { result: { accepted: true } } }
          }
          return { KernelBrowser: { result: { ok: true } } }
        },
      }

      const attached = await Mirror.attachBrowserMirror2(transport, pane, { tab_id: 't1', generation: 1, device_scale_factor: 1 }, { failure(e) { failedWith = String(e) } })
      // Wait for first reset packet to paint.
      await new Promise((resolve, reject) => {
        const deadline = Date.now() + 5000
        const poll = () => {
          if (failedWith) return reject(new Error('attach failure: ' + failedWith))
          const frame = pane.querySelector('iframe')
          if (frame?.contentDocument?.querySelector('#ed')) resolve()
          else if (Date.now() > deadline) reject(new Error('timeout waiting for #ed; html=' + pane.innerHTML))
          else setTimeout(poll, 10)
        }
        poll()
      })
      const frame = pane.querySelector('iframe')
      const doc = frame.contentDocument
      const ed = doc.querySelector('#ed')
      ed.focus()
      const range = doc.createRange()
      range.setStart(ed.firstChild, 0)
      range.setEnd(ed.firstChild, 5)
      const sel = doc.getSelection()
      sel.removeAllRanges()
      sel.addRange(range)

      const press = async (init) => {
        const before = sent.length
        const ev = new doc.defaultView.KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init })
        ed.dispatchEvent(ev)
        await new Promise(r => setTimeout(r, 10))
        return { prevented: ev.defaultPrevented, actions: sent.slice(before).filter(a => a.kind === 'key').map(a => a.key) }
      }

      const mac = /Mac/.test(platform)
      const primary = mac ? { metaKey: true } : { ctrlKey: true }

      const results = {
        bold: await press({ key: 'b', code: 'KeyB', ...primary }),
        italic: await press({ key: 'i', code: 'KeyI', ...primary }),
        underline: await press({ key: 'u', code: 'KeyU', ...primary }),
        strike: await press({ key: 'X', code: 'KeyX', shiftKey: true, ...primary }),
        slash: await press({ key: '/', code: 'Slash', ...primary }),
        undo: await press({ key: 'z', code: 'KeyZ', ...primary }),
        redo: await press({ key: 'Z', code: 'KeyZ', shiftKey: true, ...primary }),
        link: await press({ key: 'k', code: 'KeyK', ...primary }),
        submit: await press({ key: 'Enter', code: 'Enter', ...primary }),
        // Chariox's own shortcuts must NOT be forwarded as page chords:
        capture: await press({ key: 'S', code: 'KeyS', shiftKey: true, ...primary }),
        charioxMacHelp: await press({ key: 'K', code: 'KeyK', shiftKey: true, ...primary }),
        charioxMacMax: await press({ key: 'Enter', code: 'Enter', shiftKey: true, ...primary }),
        charioxMacCarry: await press({ key: ' ', code: 'Space', shiftKey: true, ...primary }),
        // Browser reserved shortcuts must NOT be swallowed as page chords:
        find: await press({ key: 'f', code: 'KeyF', ...primary }),
        reload: await press({ key: 'r', code: 'KeyR', ...primary }),
        addressBar: await press({ key: 'l', code: 'KeyL', ...primary }),
        print: await press({ key: 'p', code: 'KeyP', ...primary }),
        newWin: await press({ key: 'n', code: 'KeyN', ...primary }),
        devtools: await press({ key: 'I', code: 'KeyI', shiftKey: true, ...primary }),
        // Native viewer clipboard / select all must stay native:
        selectAll: await press({ key: 'a', code: 'KeyA', ...primary }),
        copy: await press({ key: 'c', code: 'KeyC', ...primary }),
        paste: await press({ key: 'v', code: 'KeyV', ...primary }),
        cut: await press({ key: 'x', code: 'KeyX', ...primary }),
        // Tab / history shortcuts stay with the browser window:
        newTab: await press({ key: 't', code: 'KeyT', ...primary }),
        closeTab: await press({ key: 'w', code: 'KeyW', ...primary }),
        // Wrong platform modifier must NOT trigger bold:
        wrongModBold: await press({ key: 'b', code: 'KeyB', ...(mac ? { ctrlKey: true } : { metaKey: true }) }),
        tabShortcuts,
        historyShortcuts,
      }
      await attached.close()
      return results
    }

    return {
      linux: await runPlatform('Linux x86_64'),
      mac: await runPlatform('MacIntel'),
    }
  })

  // Cell 1 & 2: Page shortcuts arrive on Linux (Ctrl) and Mac (Cmd).
  for (const [os, res] of Object.entries(viewerOut)) {
    assert.deepEqual(res.bold, { prevented: true, actions: ['Ctrl+B'] }, `${os}: bold`)
    assert.deepEqual(res.italic, { prevented: true, actions: ['Ctrl+I'] }, `${os}: italic`)
    assert.deepEqual(res.underline, { prevented: true, actions: ['Ctrl+U'] }, `${os}: underline`)
    assert.deepEqual(res.strike, { prevented: true, actions: ['Ctrl+Shift+X'] }, `${os}: strikethrough`)
    assert.deepEqual(res.slash, { prevented: true, actions: ['Ctrl+/'] }, `${os}: slash`)
    assert.deepEqual(res.undo, { prevented: true, actions: ['Ctrl+Z'] }, `${os}: undo`)
    assert.deepEqual(res.redo, { prevented: true, actions: ['Ctrl+Shift+Z'] }, `${os}: redo`)
    assert.deepEqual(res.link, { prevented: true, actions: ['Ctrl+K'] }, `${os}: link`)
    assert.deepEqual(res.submit, { prevented: true, actions: ['Ctrl+Enter'] }, `${os}: submit`)

    // Cell 3: Chariox's own shortcuts stay untouched.
    assert.deepEqual(res.capture, { prevented: false, actions: [] }, `${os}: Ctrl/Cmd+Shift+S stays with Chariox capture`)
    assert.deepEqual(res.charioxMacCarry, { prevented: false, actions: [] }, `${os}: Shift+primary+Space stays untouched`)

    // Cell 4: Browser-reserved shortcuts & native clipboard/selection stay untouched.
    for (const name of ['find', 'reload', 'addressBar', 'print', 'newWin', 'devtools', 'selectAll', 'copy', 'paste', 'cut']) {
      assert.deepEqual(res[name], { prevented: false, actions: [] }, `${os}: ${name} stays with browser/viewer`)
    }
    assert.deepEqual(res.tabShortcuts, ['new', 'close'], `${os}: tab shortcuts still route to browser window`)
    assert.deepEqual(res.wrongModBold, { prevented: false, actions: [] }, `${os}: wrong platform modifier does not trigger bold`)
  }
  // Mac-specific Chariox shortcuts (Shift+Meta+K = shortcutHelp, Shift+Meta+Enter = maximizeWindow) stay untouched on Mac:
  assert.deepEqual(viewerOut.mac.charioxMacHelp, { prevented: false, actions: [] }, 'mac: Cmd+Shift+K stays with Chariox')
  assert.deepEqual(viewerOut.mac.charioxMacMax, { prevented: false, actions: [] }, 'mac: Cmd+Shift+Enter stays with Chariox')

  // 2. Real kernel Mirror2.resolveInput -> inputHostTab -> CDP -> real Chromium contenteditable editor!
  const editorPage = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: 1 })
  await editorPage.setContent('<!doctype html><div id="ed" contenteditable="true">hello world</div>')
  await editorPage.evaluate(() => {
    window.__shortcuts = []
    const ed = document.getElementById('ed')
    ed.addEventListener('keydown', e => window.__shortcuts.push({ key: e.key, code: e.code, ctrl: e.ctrlKey, shift: e.shiftKey }))
    ed.focus()
    const r = document.createRange()
    r.setStart(ed.firstChild, 0)
    r.setEnd(ed.firstChild, 5)
    const s = getSelection()
    s.removeAllRanges()
    s.addRange(r)
  })

  const cdp = await editorPage.context().newCDPSession(editorPage)
  const { frameTree } = await cdp.send('Page.getFrameTree')
  const docId = frameTree.frame.loaderId
  const connection = {
    isOpen: () => true,
    send: (method, params) => cdp.send(method, params),
  }
  const policy = {}
  const world = { contextId: 1, sessionId: 's', frame: frameTree.frame, ref: 'm', connection }
  const tab = { tab_id: 't1', target_id: 'target1', document_id: docId }
  const stream = { id: 's1', world, tab_id: 't1', document_id: docId, policy, issued: 1, resetAt: 1, attrSequence: new Map(), frameSlots: new Map(), frames: new Map() }
  const mirror = new Mirror2({ host: { generation: 1, protection: policy, browser: { connection } }, assertWebTab() {}, require: () => stream })
  mirror.world = async () => world
  const fakeBrowser = {
    resolvePageTarget: async () => ({ connection, sessionId: undefined }),
    currentPageFrame: () => ({ connection, sessionId: undefined, frame: frameTree.frame }),
    inputCapture: { run: async (_c, _s, fn) => fn() },
  }

  for (const key of [viewerOut.linux.bold.actions[0], viewerOut.linux.italic.actions[0], viewerOut.linux.underline.actions[0]]) {
    const resolved = await mirror.resolveInput(stream, tab, { subscription_id: 's1', sequence: 1, action: { kind: 'key', key } }, 'scope')
    await inputHostTab(fakeBrowser, tab, resolved.input, { inputGuard: resolved.guard })
  }

  const editorState = await editorPage.evaluate(() => ({
    html: document.getElementById('ed').innerHTML,
    shortcuts: window.__shortcuts,
  }))
  assert.equal(editorState.html, '<b><i><u>hello</u></i></b> world')
  assert.deepEqual(editorState.shortcuts, [
    { key: 'b', code: 'KeyB', ctrl: true, shift: false },
    { key: 'i', code: 'KeyI', ctrl: true, shift: false },
    { key: 'u', code: 'KeyU', ctrl: true, shift: false },
  ])
})
