// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11 row 2099: what a person types on the live video or in the page copy reaches the page as it does in a plain
// Chrome: the same key events with the same key, code and Shift, and the same text in a field, once; and the keyboard goes on
// working after it. The viewer's canvas and copy, the kernel's own browser host and both Chromes are real; only the wire
// between them is left out.
import assert from 'node:assert/strict'
import { mkdir, mkdtemp, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import path from 'node:path'
import test from 'node:test'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { constants as zlib, inflateRawSync } from 'node:zlib'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const { chromium } = await import(process.env.PLAYWRIGHT_MODULE ?? 'playwright-core')
// TYPING_TREE runs the same comparison on another checkout (a released version).
const tree = process.env.TYPING_TREE ?? fileURLToPath(new URL('../../..', import.meta.url))
const executablePath = process.env.CHROMIUM_EXECUTABLE
process.env.CHARIOX_KERNEL_BROWSER_EXECUTABLE ??= executablePath
const { KernelBrowserHost } = await import(pathToFileURL(path.join(tree, 'apps/kernel/slice-linux-docker/docker/kernel-browser-host.mjs')))
const bundle = await build({
  stdin: { contents: `export {bindBrowserCanvasInput} from './canvas-text-input.ts';export {getBrowserKeyboardTarget} from './phone-keyboard-sink.ts';export {BrowserMirror2Renderer,decodeMirror2Packet} from '../kernel/browser-mirror2.ts'`, resolveDir: path.join(tree, 'packages/ui-shell/src/kernel-browser'), loader: 'ts' },
  bundle: true, format: 'iife', globalName: 'View', write: false,
  plugins: [{ name: 'workspace', setup(b) { b.onResolve({ filter: /^@chariox\/kernel-transport\// }, args => ({ path: path.join(tree, `packages/kernel-transport/src/${args.path.split('/').slice(2).join('/')}.ts`) })) } }],
})
const markup = `<!doctype html><meta charset="utf-8"><title>keys</title><body tabindex="-1"><input id="field"><button id="button" onclick="log.push(['clicked'])">go</button><script>
window.log=[];for(const type of ['keydown','keypress','beforeinput','input','keyup'])addEventListener(type,e=>{
 if(!window.modifiersToo&&['Shift','Control','Alt'].includes(e.key))return;
 log.push(type.startsWith('key')?[type,e.key,e.code,(e.shiftKey?'S':'')+(e.ctrlKey?'C':'')+(e.altKey?'A':''),e.repeat]:[type,e.data])},true)</script>`

const viewer = async (browser, width, platform, protocol = 1051) => {
  const page = await browser.newPage({ viewport: { width, height: 700 } })
  if (platform) await page.addInitScript(platform => Object.defineProperty(Navigator.prototype, 'platform', { get: () => platform }), platform)
  if (platform) await page.goto('about:blank')
  await page.setContent('<!doctype html><canvas id="video" tabindex="0" width="300" height="200"></canvas>')
  await page.addScriptTag({ content: bundle.outputFiles[0].text })
  await page.evaluate(protocol => { window.sent = []; window.release = View.bindBrowserCanvasInput(document.getElementById('video'), value => sent.push(value), protocol, true); document.getElementById('video').focus() }, protocol)
  return page
}
const press = keys => async page => { for (const key of keys) await page.keyboard.press(key) }
const steps = (...all) => async page => { for (const step of all) await step(page) }
const cdpOf = page => page.context().newCDPSession(page)
const keyEvent = (cdp, type, key, code, windowsVirtualKeyCode, more = {}) => cdp.send('Input.dispatchKeyEvent', { type, key, code, windowsVirtualKeyCode, ...more })
/** A letter with a key of its own on the person's keyboard. */
const one = (key, code, wvk, modifiers = 0) => async page => { const cdp = await cdpOf(page); await keyEvent(cdp, 'keyDown', key, code, wvk, { text: key, unmodifiedText: key, modifiers }); await keyEvent(cdp, 'keyUp', key, code, wvk, { modifiers }) }
const compose = async (cdp, texts, text, replaced) => {
  for (const each of texts) { await keyEvent(cdp, 'rawKeyDown', 'Process', '', 229); await cdp.send('Input.imeSetComposition', { text: each, selectionStart: each.length, selectionEnd: each.length, ...replaced }) }
  await cdp.send('Input.insertText', { text })
}
const composed = (texts, text) => async page => compose(await cdpOf(page), texts, text)
/** A dead key, then the letter: composed on macOS and Linux. */
const dead = (mark, text) => async page => { const cdp = await cdpOf(page); await keyEvent(cdp, 'rawKeyDown', 'Dead', 'Quote', 222); await keyEvent(cdp, 'keyUp', 'Dead', 'Quote', 222); await compose(cdp, [mark], text) }
/** Put in whole: the emoji picker, a phone's suggestion. */
const whole = text => async page => { await (await cdpOf(page)).send('Input.insertText', { text }) }
/** macOS: a held key types once, then its repeats type nothing while the other letters are offered; the chosen one replaces it. */
const chosen = (first, text) => async page => {
  const cdp = await cdpOf(page), code = `Key${first.toUpperCase()}`, wvk = first.toUpperCase().charCodeAt(0)
  await keyEvent(cdp, 'keyDown', first, code, wvk, { text: first }); for (let i = 0; i < 3; i++) await keyEvent(cdp, 'rawKeyDown', first, code, wvk, { autoRepeat: true }); await keyEvent(cdp, 'keyUp', first, code, wvk)
  await compose(cdp, [text], text, { replacementStart: 0, replacementEnd: 1 })
}
/** The clipboard is filled in a page of its own: the view keeps its focus. */
const paste = text => async page => {
  const helper = await page.context().browser().newPage(); await helper.setContent('<textarea></textarea>')
  await helper.evaluate(text => { const area = document.querySelector('textarea'); area.value = text; area.select(); document.execCommand('copy') }, text); await helper.close()
  const cdp = await cdpOf(page)
  await keyEvent(cdp, 'keyDown', 'v', 'KeyV', 86, { modifiers: 2, commands: ['paste'] }); await keyEvent(cdp, 'keyUp', 'v', 'KeyV', 86, { modifiers: 2 })
}
// Every printing key of a person's keyboard, in the order of its rows. A blank: a dead key, or no character.
const CODES = ['Backquote', ...[...'1234567890'].map(digit => `Digit${digit}`), 'Minus', 'Equal', ...[...'QWERTYUIOP'].map(letter => `Key${letter}`), 'BracketLeft', 'BracketRight',
  ...[...'ASDFGHJKL'].map(letter => `Key${letter}`), 'Semicolon', 'Quote', 'Backslash', 'IntlBackslash', ...[...'ZXCVBNM'].map(letter => `Key${letter}`), 'Comma', 'Period', 'Slash']
const LAYOUTS = {
  'a Spanish Mac keyboard': {
    alone: "º1234567890'¡" + 'qwertyuiop +' + 'asdfghjklñ ç' + '<zxcvbnm,.-', Shift: 'ª!"·$%&/()=?¿' + 'QWERTYUIOP *' + 'ASDFGHJKLÑ Ç' + '>ZXCVBNM;:_',
    Option: '\\|@#¢∞¬÷“”≠ ‚' + 'œæ€®†¥  øπ[]' + 'å∫∂ƒ\uf8ff™¶§ ~{}' + '≤Ω∑©√ß µ„…–', 'Shift and Option': '°ı˝•£‰ ⁄‘’≈¸˛' + 'ŒÆ€ ‡   Ø∏ ±' + 'Å  ﬁﬂ    ˜«»' + '≥  ◊    … —',
  },
  'a German Mac keyboard': {
    alone: ' 1234567890ß ' + 'qwertzuiopü+' + 'asdfghjklöä#' + '<yxcvbnm,.-', Shift: '°!"§$%&/()=? ' + 'QWERTZUIOPÜ*' + "ASDFGHJKLÖÄ'" + '>YXCVBNM;:_',
    Option: "„¡“¶¢[]|{}≠¿'" + '«∑€®†Ω¨⁄øπ•±' + 'å‚∂ƒ©ªº∆@œæ‘' + '≤¥≈ç√∫~µ∞…–', 'Shift and Option': '“¬”#£ﬁ^\\˜·¯˙˚' + '»„‰¸˝ˇÁÛØ∏° ' + 'ÅÍ™ÏÌÓıˆﬂŒÆ’' + '≥‡ÙÇ◊‹›˘˛÷—',
  },
  'a Spanish Windows keyboard': { AltGr: '\\|@#~€¬' + ' '.repeat(6) + '  €' + ' '.repeat(7) + '[]' + ' '.repeat(10) + '{}' + ' '.repeat(11) },
}
const held = { alone: 0, Shift: 8, Option: 1, 'Shift and Option': 9, AltGr: 0 }
/** Types one level of a layout: the key names its character and the modifiers held, and the character comes with it, as the system gives it. */
const level = (chars, name) => async page => {
  assert.equal([...chars].length, CODES.length, name)
  const cdp = await cdpOf(page), modifiers = held[name], extra = [['Alt', 'AltLeft', 18, 1], ['Shift', 'ShiftLeft', 16, 8]].filter(([, , , bit]) => modifiers & bit)
  if (name === 'AltGr') await page.evaluate(() => { const own = KeyboardEvent.prototype.getModifierState; KeyboardEvent.prototype.getModifierState = function (which) { return which === 'AltGraph' || own.call(this, which) } })
  for (const [key, code, wvk] of extra) await keyEvent(cdp, 'rawKeyDown', key, code, wvk, { modifiers })
  for (const [index, char] of [...chars].entries()) {
    if (char === ' ') continue
    const code = CODES[index], wvk = /^(Key|Digit)/.test(code) ? code.at(-1).charCodeAt(0) : 186 + index % 7
    await keyEvent(cdp, 'rawKeyDown', char, code, wvk, { modifiers }); await keyEvent(cdp, 'char', char, code, wvk, { text: char, unmodifiedText: char, modifiers: modifiers & 8 }); await keyEvent(cdp, 'keyUp', char, code, wvk, { modifiers })
  }
  for (const [key, code, wvk] of extra) await keyEvent(cdp, 'keyUp', key, code, wvk)
}
// The kernel's browser runs with a US keyboard: what its own keys write for what the viewer sent. A shortcut writes nothing.
const US = ["`1234567890-=qwertyuiop[]\\asdfghjkl;'zxcvbnm,./", '~!@#$%^&*()_+QWERTYUIOP{}|ASDFGHJKL:"ZXCVBNM<>?']
const writes = ({ kind, text, key, modifiers = 0 }) => kind === 'text' ? text : kind !== 'key' ? '' : modifiers & 7 ? `[shortcut ${key}]` : modifiers & 8 && US[0].includes(key) ? US[1][US[0].indexOf(key)] : key
// events: the page sees the same key events; text: the same text once, with no key press made up for it.
const cases = [
  ['letters', press(['a', 'z', 'q']), 'events'],
  ['capital letters and signs with Shift', press(['Shift+KeyA', 'Shift+Digit1', 'Shift+Slash']), 'events'],
  ['digits and signs', press(['7', '-', '.', '/', 'Space']), 'events'],
  ['editing keys among letters', press(['a', 'b', 'Backspace', 'c', 'ArrowLeft', 'd', 'Enter']), 'events'],
  ['a dead key and a vowel', steps(...['á', 'é', 'í', 'ó', 'ú'].map(letter => dead('´', letter)), dead('¨', 'ü')), 'text'],
  ['a dead key and a letter without composition', steps(async page => { const cdp = await cdpOf(page); await keyEvent(cdp, 'rawKeyDown', 'Dead', 'Quote', 222); await keyEvent(cdp, 'keyUp', 'Dead', 'Quote', 222) }, one('é', 'KeyE', 69)), 'letters'],
  ['Spanish letters and signs', steps(one('ñ', 'Semicolon', 192), one('Ñ', 'Semicolon', 192, 8), one('¿', 'Equal', 187, 8), one('¡', 'Equal', 187)), 'letters'],
  ['signs with other keys than on a US keyboard', steps(one('/', 'Digit7', 55, 8), one('=', 'Digit0', 48, 8), one('1', 'Digit1', 49, 8), one('"', 'Digit2', 50, 8)), 'letters'],
  ['German letters', steps(one('ä', 'Quote', 222), one('ö', 'Semicolon', 186), one('ü', 'BracketLeft', 219), one('ß', 'Minus', 189), one('Ä', 'Quote', 222, 8)), 'letters'],
  ['a composed word', composed(['と', 'とう', '東京'], '東京'), 'text'],
  ['a word that replaces the composed one', composed(['h', 'hy', 'hyva'], 'hyvää'), 'text'],
  ['dictated words', composed(['hola', 'hola qué', 'hola qué tal'], 'hola qué tal'), 'text'],
  ['a composition taken back', async page => { const cdp = await cdpOf(page); await cdp.send('Input.imeSetComposition', { text: 'x', selectionStart: 1, selectionEnd: 1 }); await cdp.send('Input.imeSetComposition', { text: '', selectionStart: 0, selectionEnd: 0 }) }, 'text'],
  ['an emoji from the picker', whole('😀'), 'text'],
  ['a letter chosen while its key is held', chosen('e', 'é'), 'chosen'],
  ['a held key that repeats, on macOS', async page => { for (let i = 0; i < 4; i++) await page.keyboard.down('e'); await page.keyboard.up('e') }, 'held'],
  ['pasted text', paste('two words'), 'text'],
  ...Object.entries(LAYOUTS).flatMap(([layout, levels]) => Object.entries(levels).map(([name, chars]) => [`every key of ${layout}, ${name}`, level(chars, name), 'layout', chars.replaceAll(' ', '') + 'b'])),
]

// Protocol 1093: the video gets each key's way down, its repeats and its way up.
const holding = (...keys) => async page => { for (const [action, key] of keys) await page.keyboard[action](key) }
const strokeCases = [
  ['Shift, Control and Alt alone', press(['Shift', 'Control', 'Alt', 'ShiftRight']), 'events'],
  ['a held letter that repeats', holding(['down', 'a'], ['down', 'a'], ['down', 'a'], ['up', 'a']), 'events'],
  ['a held arrow that repeats', holding(['down', 'ArrowLeft'], ['down', 'ArrowLeft'], ['up', 'ArrowLeft']), 'events'],
  ['two keys held together', holding(['down', 'w'], ['down', 'd'], ['up', 'w'], ['up', 'd']), 'events'],
  ['Shift let go before its letter', holding(['down', 'Shift'], ['down', 'A'], ['up', 'Shift'], ['up', 'A']), 'events'],
  ['marking words with Shift and the arrows', press(['x', 'y', 'Shift+ArrowLeft', 'z']), 'events'],
  ['shortcuts', press(['x', 'Control+KeyA', 'Alt+KeyQ', 'Control+Shift+ArrowLeft']), 'events'],
  ['the number pad', steps(one('5', 'Numpad5', 101), one('+', 'NumpadAdd', 107), one('.', 'NumpadDecimal', 110)), 'events'],
]

/** The page copy: the viewer's renderer, fed by the host's own packets. */
async function copyView(browser, host, tab, generation) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 700 } }), sent = [], errors = []
  await page.setContent('<!doctype html><div id="copy" style="width:1280px;height:700px"></div>'); await page.addScriptTag({ content: bundle.outputFiles[0].text })
  const { subscription_id } = await host.request({ op: 'mirror_subscribe', tab_id: tab, generation, device_scale_factor: 1, wire: 2 })
  let queue = Promise.resolve(), sequence = 0, bytes = Buffer.alloc(0), base, open = true
  await page.exposeFunction('send', action => { sent.push(action); return queue = queue.catch(() => {}).then(() => host.request({ op: 'input', tab_id: tab, generation, document_id: base.document_id, input: { kind: 'mirror', subscription_id, sequence, action } })).catch(error => { errors.push(error.message); throw error }) })
  await page.evaluate(async () => { window.copy = new View.BrowserMirror2Renderer(document.getElementById('copy'), action => window.send(action)); await copy.ready() })
  const pump = (async () => {
    while (open) {
      let packet = await host.request({ op: 'mirror_next', subscription_id, generation, after_sequence: sequence, drift_nodes: [], wait_ms: 100 })
      if (packet.sequence === sequence) continue
      sequence = packet.sequence; if (packet.reset) bytes = Buffer.alloc(0)
      if (packet.encoding === 'deflate') {
        bytes = Buffer.concat([bytes, Buffer.from(packet.packet_base64, 'base64')])
        const plain = inflateRawSync(bytes, { finishFlush: zlib.Z_SYNC_FLUSH })
        packet = { ...JSON.parse(plain.subarray(plain.length - packet.packet_bytes)), resources: packet.resources ?? [], tiles: packet.tiles ?? [] }
      }
      if (!packet.reset && !packet.subscription_id) {
        const header = name => Object.hasOwn(packet, name) ? packet[name] : base[name] ?? null
        packet = { ...packet, wire: 2, resources: packet.resources ?? [], tiles: packet.tiles ?? [], subscription_id, tab_id: base.tab_id, generation, document_id: base.document_id, base_sequence: packet.sequence - 1, reset: false,
          css_width: base.css_width, css_height: base.css_height, device_scale_factor: base.device_scale_factor, scroll: header('scroll'), focused: header('focused'), selection: header('selection'), fragment: header('fragment') }
      }
      base = packet; await page.evaluate(packet => copy.apply(View.decodeMirror2Packet(packet)), packet)
    }
  })().catch(error => { if (open) errors.push(error.message) })
  return { page, sent, errors, async close() { open = false; await pump; await page.close() }, settled: async () => { await page.waitForTimeout(60); await queue.catch(() => {}) } }
}

for (const show of ['the video', 'the video that takes keys down and up', 'the page copy']) test(`row 2099: typing on ${show} reaches the page as in a plain Chrome`, { timeout: 200_000 }, async t => {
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
  const strokes = show === 'the video that takes keys down and up'
  if (strokes) { await plain.evaluate('window.modifiersToo=true'); await evaluate('window.modifiersToo=true') }
  const copy = show === 'the page copy' ? await copyView(browser, host, tab.tab_id, opened.generation) : null
  const read = "({value:field.value,log:log.map(e=>e.join(' '))})"
  /** Types it through the view and returns what was sent for it. */
  const through = async (type, where, platform) => {
    if (!copy) {
      const view = await viewer(browser, 1280, platform, strokes ? 1093 : undefined); await type(view); await view.waitForTimeout(30)
      const sent = await view.evaluate(() => window.sent); await view.close()
      for (const input of sent) await host.request({ op: 'input', ...bound, _display_input: true, input })
      return sent
    }
    await copy.page.waitForFunction(where => { const own = window.copy.frame?.contentDocument, field = own?.getElementById('field'); return field && field.value === '' && (own.activeElement === field) === (where === 'field') }, where, { timeout: 5000 })
    await copy.page.evaluate(where => { copy.frame.focus(); const own = copy.frame.contentDocument; if (where === 'field') own.getElementById('field').focus() }, where)
    await copy.page.evaluate(platform => { delete navigator.platform; if (platform) Object.defineProperty(navigator, 'platform', { value: platform, configurable: true }) }, platform)
    await copy.settled(); copy.sent.length = copy.errors.length = 0
    await type(copy.page); await copy.settled()
    // Text with no field to go to: the host refuses it, as it goes nowhere in Chrome either.
    assert.deepEqual(copy.errors.filter(message => where === 'field' || !message.endsWith('mirror observation unavailable')), [])
    return [...copy.sent]
  }
  // A plain letter after each: nothing that was typed may leave the keyboard dead.
  for (const [name, type, kind, characters] of strokes ? [...cases, ...strokeCases] : cases) for (const where of ['field', 'page']) {
    if (kind === 'layout' && where === 'page') continue
    // Chrome offers no composition where nothing can be typed; in the copy that is so on a page without a field.
    if (copy && where === 'page' && ['text', 'chosen'].includes(kind) && name !== 'pasted text') continue
    await t.test(`${name}, ${where === 'field' ? 'in a text field' : 'on a page that listens for keys'}`, async () => {
    await plain.evaluate(reset(where)); await evaluate(reset(where))
    const typed = steps(type, press(['b']))
    await typed(plain); const sent = await through(typed, where, name.includes('Windows') ? 'Win32' : ['chosen', 'held', 'layout'].includes(kind) ? 'MacIntel' : undefined)
    for (let i = 0; i < 60 && await evaluate("log.filter(e=>e[0]==='keyup'&&e[1]==='b').length") !== await plain.evaluate("log.filter(e=>e[0]==='keyup'&&e[1]==='b').length"); i++) await new Promise(resolve => setTimeout(resolve, 25))
    const ours = await evaluate(read), own = await plain.evaluate(read), keys = ours.log.filter(line => line.startsWith('key'))
    if (process.env.TYPING_REPORT) console.log(`RESULT ${show} | ${where} | ${name} | plain ${JSON.stringify(own.value)} ours ${JSON.stringify(ours.value)} | b ${keys.filter(line => line === 'keydown b KeyB  false').length} | sent ${JSON.stringify(sent)}`)
    const modifier = line => /^key\w+ (Shift|Control|Alt) /.test(line), dead = line => / (Dead|Process) /.test(line)
    if (strokes && (['events', 'letters', 'held'].includes(kind) || kind === 'layout' && /, (alone|Shift)$/.test(name))) {
      // As on the person's own screen, to the last event.
      assert.deepEqual(ours, { ...own, log: own.log.filter(line => !dead(line)) }, `sent ${JSON.stringify(sent)}`); if (kind === 'layout') assert.equal(ours.value, characters)
    } else if (strokes && kind === 'layout') {
      assert.equal(own.value, characters, 'the plain Chrome'); assert.equal(ours.value, characters, `sent ${JSON.stringify(sent)}`)
      assert.deepEqual(ours.log.filter(modifier), own.log.filter(modifier), 'Option and Shift themselves')
    } else if (kind === 'layout') {
      assert.equal(own.value, characters, 'the plain Chrome'); assert.equal(ours.value, characters, `sent ${JSON.stringify(sent)}`)
      assert.equal(sent.map(writes).join(''), characters, 'with the keys of a US keyboard')
    } else if (kind === 'held') { // each repeat is a press of its own: no repeat mark, but as many letters
      const presses = log => log.filter(line => line.startsWith('keydown e KeyE')).length
      assert.equal(ours.value, own.value, `sent ${JSON.stringify(sent)}`); assert.equal(presses(ours.log), presses(own.log), `sent ${JSON.stringify(sent)}`); assert.equal(presses(ours.log), 4)
    } else if (kind === 'events') assert.deepEqual(ours, own, `sent ${JSON.stringify(sent)}`)
    else {
      assert.equal(ours.value, own.value, `sent ${JSON.stringify(sent)}`); if (where === 'field') assert.ok(own.value.endsWith('b'))
      // No key press is made up for text; the letter after it is one. A letter with a key of its own is a key press in the copy.
      const real = own.log.filter(line => line.startsWith('key') && !modifier(line)), after = real.filter(line => line.includes(' b KeyB')), names = lines => lines.map(line => line.split(' ').slice(0, 2).join(' '))
      if (kind === 'letters' && (copy || name.startsWith('signs'))) assert.deepEqual(names(keys), names(real).filter(line => !line.endsWith('Dead')), `sent ${JSON.stringify(sent)}`)
      else assert.deepEqual(keys.filter(line => !modifier(line)).filter(line => kind !== 'chosen' || !line.includes('Backspace') && !line.endsWith('true')), [...(kind === 'chosen' ? real.filter(line => line.includes(' e KeyE') && !line.endsWith('true')) : []), ...after], `sent ${JSON.stringify(sent)}`)
    }
  })
  }
  if (copy) { await copy.close(); return }
  if (strokes) {
    const settle = async (own, line) => { for (let i = 0; i < 60 && !(await evaluate(read)).log.includes(line); i++) await new Promise(resolve => setTimeout(resolve, 25)); await new Promise(resolve => setTimeout(resolve, 60)); return [(await evaluate(read)).log, own && (await plain.evaluate(read)).log] }
    const onButton = "log.length=0;document.getElementById('button').focus()"
    await t.test('Space presses the button that has the focus when it goes up, as in Chrome', async () => {
      await plain.evaluate(onButton); await evaluate(onButton); await press(['Space'])(plain); await through(press(['Space']), 'page')
      const [ours, own] = await settle(true, 'clicked'); assert.deepEqual(ours, own); assert.equal(ours.filter(line => line === 'clicked').length, 1)
    })
    // The view's window or field loses the keyboard, the view closes: what is down goes up, no letter is typed, no button is pressed.
    for (const [name, away] of [['the window loses the keyboard', 'window.dispatchEvent(new Event("blur"))'], ['the field loses the keyboard', 'document.activeElement.blur()'], ['the view closes', 'release()']]) await t.test(`a held key when ${name}`, async () => {
      for (const [key, start, log] of [['a', reset('field'), ['keydown a KeyA  false', 'keyup a KeyA  false']], ['Space', onButton, ['keydown   Space  false', 'keyup Unidentified   false']]]) {
        await evaluate(start)
        const sent = await through(async page => { await page.keyboard.down(key); await page.evaluate(away); await page.keyboard.up(key) }, 'page')
        const [ours] = await settle(false, log[1])
        assert.deepEqual(ours.filter(line => line.startsWith('keyd') || line.startsWith('keyu') || line === 'clicked'), log, `sent ${JSON.stringify(sent)}`)
      }
    })
    await t.test('a held key when the line breaks: three seconds without a word', async () => {
      await evaluate(reset('field'))
      await host.request({ op: 'input', ...bound, _display_input: true, input: { kind: 'keystroke', phase: 'down', press: 900, key: 'a', code: 'KeyA', key_code: 65 } })
      const from = Date.now(); while (!(await evaluate(read)).log.some(line => line.startsWith('keyup')) && Date.now() - from < 6000) await new Promise(resolve => setTimeout(resolve, 50))
      const { value } = await evaluate(read); assert.equal(value, 'a'); assert.ok(Date.now() - from > 2500 && Date.now() - from < 4500, `${Date.now() - from} ms`)
      assert.equal(host.heldKeys.entries.size, 0)
    })
    await t.test('a held key when the page changes types nothing on the next one', async () => {
      await evaluate(reset('field'))
      const stroke = (phase, more) => host.request({ op: 'input', ...bound, _display_input: true, input: { kind: 'keystroke', phase, press: 901, ...(phase === 'down' ? { key: 'a', code: 'KeyA', key_code: 65 } : {}), ...more } })
      await stroke('down'); await host.request({ op: 'navigate', tab_id: bound.tab_id, generation: bound.generation, document_id: bound.document_id, url: `${url}?next` })
      for (let i = 0; i < 200 && !await evaluate("location.search==='?next'&&document.readyState==='complete'&&!!window.log").catch(() => false); i++) await new Promise(resolve => setTimeout(resolve, 25))
      await evaluate('field.focus()'); await stroke('down', { repeat: true }).catch(() => {}); await stroke('up').catch(() => {})
      const { value, log } = await evaluate(read); assert.equal(value, ''); assert.equal(log.some(line => line.startsWith('keydown')), false, JSON.stringify(log))
      assert.equal(host.heldKeys.entries.size, 0)
    })
    return
  }
  await t.test('letters tapped on the phone keyboard, at 390 px', async () => {
    await plain.evaluate(reset('field')); await evaluate(reset('field')); await press(['a', 'Shift+KeyB', '1'])(plain)
    const view = await viewer(browser, 390)
    await view.evaluate(() => { const target = View.getBrowserKeyboardTarget(document.getElementById('video')); for (const letter of ['a', 'B', '1', 'ñ']) target.sendText(letter) })
    const sent = await view.evaluate(() => window.sent); await view.close()
    for (const input of sent) await host.request({ op: 'input', ...bound, input })
    const ours = await evaluate(read), own = await plain.evaluate(read)
    assert.equal(ours.value, own.value + 'ñ'); assert.deepEqual(ours.log.filter(line => line.startsWith('key')), own.log.filter(line => line.startsWith('key')))
  })
  // Each repeat goes out as its own press: the page sees no repeat mark, but every letter.
  await t.test('a held key gives as many letters', async () => {
    await plain.evaluate(reset('field')); await evaluate(reset('field'))
    const hold = async page => { for (let i = 0; i < 3; i++) await page.keyboard.down('a'); await page.keyboard.up('a') }
    await hold(plain); const view = await viewer(browser, 1280); await hold(view); await view.waitForTimeout(30)
    const sent = await view.evaluate(() => window.sent); await view.close()
    for (const input of sent) await host.request({ op: 'input', ...bound, input })
    const ours = await evaluate(read), own = await plain.evaluate(read), downs = page => page.log.filter(line => line.startsWith('keydown a KeyA')).length
    assert.equal(ours.value, own.value); assert.equal(downs(ours), downs(own)); assert.equal(downs(ours), 3)
  })
})
