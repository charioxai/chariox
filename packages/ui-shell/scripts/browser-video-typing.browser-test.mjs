// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 row 2099: what a person types on the live video reaches the page as it does in a plain Chrome: the same
// key events with the same key, code and Shift, and the same text in a field, once. The viewer's canvas, the kernel's own
// browser host and both Chromes are real; only the wire between them is left out.
import assert from 'node:assert/strict'
import { mkdir, mkdtemp, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath, pathToFileURL } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
// TYPING_TREE runs the same comparison on another checkout (a released version).
const tree = process.env.TYPING_TREE ?? fileURLToPath(new URL('../../..', import.meta.url))
const executablePath = process.env.CHROMIUM_EXECUTABLE
process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE ??= executablePath
const { KernelBrowserHost } = await import(pathToFileURL(path.join(tree, 'apps/kernel/slice-linux-docker/docker/kernel-browser-host.mjs')))
const bundle = await build({
  stdin: { contents: `export {bindBrowserCanvasInput} from './canvas-text-input.ts';export {getBrowserKeyboardTarget} from './phone-keyboard-sink.ts'`, resolveDir: path.join(tree, 'packages/ui-shell/src/kernel-browser'), loader: 'ts' },
  bundle: true, format: 'iife', globalName: 'View', write: false,
  plugins: [{ name: 'workspace', setup(b) { b.onResolve({ filter: /^@chariox\/kernel-transport\// }, args => ({ path: path.join(tree, `packages/kernel-transport/src/${args.path.split('/').slice(2).join('/')}.ts`) })) } }],
})
const markup = `<!doctype html><meta charset="utf-8"><title>keys</title><body tabindex="-1"><input id="field"><script>
window.log=[];for(const type of ['keydown','keypress','beforeinput','input','keyup'])addEventListener(type,e=>{
 if(['Shift','Control','Alt'].includes(e.key))return;
 log.push(type.startsWith('key')?[type,e.key,e.code,(e.shiftKey?'S':'')+(e.ctrlKey?'C':'')+(e.altKey?'A':''),e.repeat]:[type,e.data])},true)</script>`

const viewer = async (browser, width) => {
  const page = await browser.newPage({ viewport: { width, height: 700 } })
  await page.setContent('<!doctype html><canvas id="video" tabindex="0" width="300" height="200"></canvas>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(() => { window.sent = []; View.bindBrowserCanvasInput(document.getElementById('video'), value => sent.push(value), 1051, true); document.getElementById('video').focus() })
  return page
}
const press = keys => async page => { for (const key of keys) await page.keyboard.press(key) }
const composed = text => async page => { const cdp = await page.context().newCDPSession(page); await cdp.send('Input.imeSetComposition', { text: text.slice(0, 1), selectionStart: 1, selectionEnd: 1 }); await cdp.send('Input.insertText', { text }) }
const paste = text => page => page.evaluate(text => { const data = new DataTransfer(); data.setData('text/plain', text); window.pasted = text }, text).then(async () => {
  const cdp = await page.context().newCDPSession(page); await page.evaluate(text => { const area = document.createElement('textarea'); area.value = text; document.body.append(area); const back = document.activeElement; area.select(); document.execCommand('copy'); area.remove(); back.focus() }, text)
  await cdp.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'v', code: 'KeyV', windowsVirtualKeyCode: 86, modifiers: 2, commands: ['paste'] }); await cdp.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'v', code: 'KeyV', windowsVirtualKeyCode: 86, modifiers: 2 })
})
// events: the page sees the same key events; text: the same text once, with no key press made up for it.
const cases = [
  ['letters', press(['a', 'z', 'q']), 'events'],
  ['capital letters and signs with Shift', press(['Shift+KeyA', 'Shift+Digit1', 'Shift+Slash']), 'events'],
  ['digits and signs', press(['7', '-', '.', '/', 'Space']), 'events'],
  ['editing keys among letters', press(['a', 'b', 'Backspace', 'c', 'ArrowLeft', 'd', 'Enter']), 'events'],
  ['a composed letter', composed('é'), 'text'],
  ['a composed letter, tilde', composed('ñ'), 'text'],
  ['a composed word', composed('東京'), 'text'],
  ['pasted text', paste('two words'), 'text'],
]

test('row 2099: typing on the video reaches the page as in a plain Chrome', { timeout: 100_000 }, async t => {
  const root = await mkdtemp(path.join(process.env.CHARIOX_MDACCESS_DRILL_ROOT ?? tmpdir(), 'video-typing-'))
  const server = createServer((_request, response) => { response.setHeader('Content-Type', 'text/html'); response.end(markup) })
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve))
  const url = `http://127.0.0.1:${server.address().port}/`
  const browser = await chromium.launch({ executablePath, headless: true, args: ['--disable-dev-shm-usage'] })
  const appStorageRoot = path.join(root, 'apps'); await mkdir(appStorageRoot)
  const host = new KernelBrowserHost(path.join(root, 'browser'), { appStorageRoot })
  t.after(async () => { await browser.close(); await host.stop(); server.close(); await rm(root, { recursive: true, force: true }) })
  const opened = await host.request({ op: 'open', url }), tab = opened.tabs[0]
  const { connection, sessionId } = await host.browser.resolvePageTarget(host.tabs.get(tab.tab_id).target_id)
  const evaluate = async expression => (await connection.send('Runtime.evaluate', { expression, returnByValue: true }, sessionId)).result?.value
  for (let i = 0; i < 200 && !await evaluate("document.readyState==='complete'&&!!window.log").catch(() => false); i++) await new Promise(resolve => setTimeout(resolve, 25))
  const bound = { tab_id: tab.tab_id, generation: opened.generation, document_id: (await host.request({ op: 'state' })).tabs.find(each => each.tab_id === tab.tab_id).document_id }
  const plain = await browser.newPage(); await plain.goto(url)
  const reset = where => `log.length=0;field.value='';${where === 'field' ? 'field.focus()' : 'field.blur();getSelection().removeAllRanges();document.body.focus()'}`
  for (const [name, type, kind] of cases) for (const where of ['field', 'page']) await t.test(`${name}, ${where === 'field' ? 'in a text field' : 'on a page that listens for keys'}`, async () => {
    await plain.evaluate(reset(where)); await evaluate(reset(where))
    await type(plain)
    const view = await viewer(browser, 1280)
    await type(view); await view.waitForTimeout(30)
    const sent = await view.evaluate(() => window.sent); await view.close()
    for (const input of sent) await host.request({ op: 'input', ...bound, input })
    const read = "({value:field.value,log:log.map(e=>e.join(' '))})"
    const ours = await evaluate(read), own = await plain.evaluate(read)
    if (kind === 'events') assert.deepEqual(ours, own, `sent ${JSON.stringify(sent)}`)
    else { assert.equal(ours.value, own.value); assert.deepEqual(ours.log.filter(line => line.startsWith('key')), [], `sent ${JSON.stringify(sent)}`); if (where === 'field') assert.ok(own.value) }
  })
  await t.test('letters tapped on the phone keyboard, at 390 px', async () => {
    await plain.evaluate(reset('field')); await evaluate(reset('field')); await press(['a', 'Shift+KeyB', '1'])(plain)
    const view = await viewer(browser, 390)
    await view.evaluate(() => { const target = View.getBrowserKeyboardTarget(document.getElementById('video')); for (const letter of ['a', 'B', '1', 'ñ']) target.sendText(letter) })
    const sent = await view.evaluate(() => window.sent); await view.close()
    for (const input of sent) await host.request({ op: 'input', ...bound, input })
    const read = "({value:field.value,log:log.map(e=>e.join(' '))})", ours = await evaluate(read), own = await plain.evaluate(read)
    assert.equal(ours.value, own.value + 'ñ'); assert.deepEqual(ours.log.filter(line => line.startsWith('key')), own.log.filter(line => line.startsWith('key')))
  })
  // Each repeat goes out as its own press: the page sees no repeat mark, but every letter.
  await t.test('a held key gives as many letters', async () => {
    await plain.evaluate(reset('field')); await evaluate(reset('field'))
    const hold = async page => { for (let i = 0; i < 3; i++) await page.keyboard.down('a'); await page.keyboard.up('a') }
    await hold(plain); const view = await viewer(browser, 1280); await hold(view); await view.waitForTimeout(30)
    const sent = await view.evaluate(() => window.sent); await view.close()
    for (const input of sent) await host.request({ op: 'input', ...bound, input })
    const read = "({value:field.value,log:log.map(e=>e.join(' '))})"
    const ours = await evaluate(read), own = await plain.evaluate(read), downs = page => page.log.filter(line => line.startsWith('keydown a KeyA')).length
    assert.equal(ours.value, own.value); assert.equal(downs(ours), downs(own)); assert.equal(downs(ours), 3)
  })
})
