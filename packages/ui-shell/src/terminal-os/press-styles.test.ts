// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 3102: the rules of the surfaces only a press opens stay out of the first package, and come with those surfaces' code.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from "node:fs"
import { tmpdir } from "node:os"
import { basename, dirname, join, relative, resolve } from "node:path"
import { test } from "node:test"
import { fileURLToPath, pathToFileURL } from "node:url"
import { builtInLook } from "@chariox/terminal-os-model"
import { build, transform, type BuildOptions, type Plugin } from "esbuild"
import { pressClasses, splitPressRules, type PressPieces } from "./press-rules.js"
import { loadDeferredChunkWithRetry } from "./deferred-chunk.js"
import { openWhenStyled, pressStylesPause, untilNextTry, withPressStyles } from "./press-ready.js"
import { terminalOsStylesAfterWorkflows, terminalOsStylesBeforeWorkflows } from "./styles.js"

const src = fileURLToPath(new URL("../../src/", import.meta.url))
const styleText = /(?:styles|fonts|battery-mode)(?:-[a-z]+)?\.ts$/

function sources(folder: string): string[] {
  return readdirSync(folder).flatMap(name => {
    const path = join(folder, name)
    if (statSync(path).isDirectory()) return name === "styles" ? [] : sources(path)
    return /\.tsx?$/.test(name) && !/\.test\.|\.d\.ts$|test-|^press-rules\.ts$/.test(name) && !(styleText.test(name) && !/^use-|head-style/.test(name)) ? [path] : []
  })
}
const modules = sources(src).map(path => {
  const text = readFileSync(path, "utf8")
  return { name: relative(src, path), text, press: /^import (?:\{[^}]*\} from )?"[./]*(?:terminal-os\/)?press-styles\.js"/m.test(text) }
})
const writers = (name: string) => { const word = new RegExp(`(?<![\\w-])${name}(?![\\w-])`); return modules.filter(module => word.test(module.text)) }

const minified = async (css: string) => (await transform(css, { loader: "css", minify: true })).code
const sheets = async () => Promise.all([terminalOsStylesBeforeWorkflows, terminalOsStylesAfterWorkflows].map(minified))
const whole = ({ kept, pieces }: { readonly kept: string; readonly pieces: PressPieces }) => {
  let out = "", at = 0
  for (const [place, rules] of pieces) { out += kept.slice(at, place) + rules; at = place }
  return out + kept.slice(at)
}

test("3102: the pieces put back give each sheet again, so the cascade is the one the sheet had", async () => {
  for (const css of [...await sheets(), terminalOsStylesBeforeWorkflows, terminalOsStylesAfterWorkflows]) assert.equal(whole(splitPressRules(css)), css)
})

test("3102: a rule waits only when every one of its selectors needs a press surface's name", () => {
  const names = new Set(["menu", "data-new"])
  const css = `.a{color:red}.a .menu{color:red}.a .menu,.a .row{color:red}.a:not(.menu){color:red}@media (max-width:5px){[data-new]{content:"}"}.a{color:red}}`
  const split = splitPressRules(css, names)
  assert.equal(split.kept, `.a{color:red}.a .menu,.a .row{color:red}.a:not(.menu){color:red}@media (max-width:5px){.a{color:red}}`)
  assert.deepEqual(split.pieces.map(piece => piece[1]), [".a .menu{color:red}", `[data-new]{content:"}"}`])
  assert.equal(whole(split), css)
})

test("3102: every module that writes a waiting name imports press-styles.js", () => {
  // A name after a dot is a selector that finds an element (floating-prompt.ts lists the menus it owns): it draws nothing.
  const draws = (text: string, name: string) => new RegExp(`(?<![\\w.-])${name}(?![\\w-])`).test(text)
  const missing = [...pressClasses].flatMap(name => writers(name).filter(module => !module.press && draws(module.text, name)).map(module => `${module.name} writes ${name}`))
  assert.deepEqual(missing, [])
})

test("3102: no rule of a surface that only a press opens stays in the first sheets", async () => {
  for (const css of await sheets()) {
    const kept = splitPressRules(css).kept
    const names = new Set([...kept.matchAll(/\.(-?[A-Za-z_][\w-]*)|\[(data-[\w-]+)/g)].map(match => match[1] ?? match[2]!))
    const onlyPress = new Set([...names].filter(name => { const found = writers(name); return found.length > 0 && found.every(module => module.press) }))
    // Add the name to pressClasses (press-rules.ts): only press surfaces write it, so nothing on the first picture can match its rules.
    assert.deepEqual(splitPressRules(kept, onlyPress).pieces.map(piece => piece[1]), [])
  }
})

// What draws the first picture: the shell, the first Room, a pinned Agents panel, a ringing call, and what the standalone page imports before it mounts.
function firstPictures(): string[] {
  const mount = join(src, "../../../apps/ui/src/mount.tsx")
  const beforeMount = existsSync(mount) ? [...readFileSync(mount, "utf8").matchAll(/^import [^\n]*?from "@chariox\/ui-shell\/(terminal-os\/[\w/-]+)"$/gm)].map(match => match[1]!) : []
  return ["terminal-os/index", "terminal-os/room-window", "terminal-os/agents-panel/agents-panel", "terminal-os/programs/phone/incoming-call-surface", "terminal-os/phone-bar", "terminal-os/phone-prompt-layout", ...beforeMount]
    .map(name => [".tsx", ".ts"].map(extension => name + extension).find(file => existsSync(join(src, file)))!)
}

// In a split build the place that loads a file with a press surface waits for the rules, so none may be a static import of a first picture.
test("3102: the waiting rules are not in the first package, no first picture holds a press surface, and every other load of one waits", async () => {
  const entries = firstPictures()
  assert.ok(entries.length >= 3 && entries.includes("terminal-os/room-window.tsx"), entries.join(", "))
  const { metafile } = await build({ entryPoints: [...new Set(entries)].map(entry => join(src, entry)), bundle: true, splitting: true, format: "esm", platform: "browser", packages: "external", loader: { ".css": "text" }, write: false, metafile: true, outdir: join(src, "unwritten"), logLevel: "silent" })
  const first = Object.keys(metafile.outputs).find(name => metafile.outputs[name]!.entryPoint?.endsWith("terminal-os/index.tsx"))!
  const held = new Set<string>()
  const follow = (name: string) => {
    if (held.has(name)) return
    held.add(name)
    for (const next of metafile.outputs[name]!.imports) if (next.kind === "import-statement" && !next.external) follow(next.path)
  }
  follow(first)
  const inputs = [...held].flatMap(name => Object.keys(metafile.outputs[name]!.inputs))
  assert.ok(inputs.some(input => input.endsWith("terminal-os/styles.ts")), "the shell's sheets are in the first package")
  assert.deepEqual(inputs.filter(input => /press-style-pieces\.ts$/.test(input)), [])

  const waiting = new Set(modules.filter(module => module.press).map(module => module.name))
  assert.ok(waiting.size > 40, `the surfaces wait (${waiting.size} found)`)
  const statics = new Map(Object.entries(metafile.inputs).map(([name, input]) => [relative(src, join(process.cwd(), name)), input.imports.filter(next => next.kind === "import-statement" && !next.external).map(next => relative(src, join(process.cwd(), next.path)))]))
  const late: string[] = []
  for (const entry of entries) {
    const seen = new Set<string>()
    const walk = (name: string) => {
      if (seen.has(name)) return
      seen.add(name)
      if (waiting.has(name)) late.push(`${entry} holds ${name}`)
      for (const next of statics.get(name) ?? []) walk(next)
    }
    assert.ok(statics.has(entry), `${entry} is in the build`)
    walk(entry)
  }
  assert.deepEqual(late, [])

  const reaches = (name: string, seen = new Set<string>()): boolean => !seen.has(name) && (seen.add(name), waiting.has(name) || (statics.get(name) ?? []).some(next => reaches(next, seen)))
  const loads = Object.entries(metafile.inputs).flatMap(([name, input]) => input.imports.filter(next => next.kind === "dynamic-import" && !next.external).map(next => ({ by: relative(src, join(process.cwd(), name)), of: relative(src, join(process.cwd(), next.path)), as: next.original! })))
    .filter(load => reaches(load.of))
  assert.ok(loads.length > 35, `the surfaces are loaded (${loads.length} found)`)
  const texts = new Map(modules.map(module => [module.name, module.text]))
  const bare = loads.filter(load => {
    // import("./x.js").Type is a type; every other one stands in withPressStyles(() => ...) or in the function it is given.
    const all = [...texts.get(load.by)!.replace(/^\s*(?:\/\/|\/?\*).*$/gm, "").matchAll(new RegExp(`(.{0,90})(?<!typeof )import\\("${load.as.replaceAll(".", "\\.")}"\\)(?!\\.(?!then\\())`, "gs"))]
    return !all.length || all.some(match => !/withPressStyles\((?:async )?\(\) => (?:\{\s*const \w+ = await )?$/.test(match[1]!))
  })
  assert.deepEqual(bare.map(load => `${load.by} loads ${load.of} without withPressStyles`), [])
})

const turn = () => new Promise<void>(done => setTimeout(done, 0))
const noRules = { pressStylePieces: [[], []] } as const
const lost = () => new TypeError("Failed to fetch dynamically imported module: https://host/chunk.js")

test("3102: a surface opens only once the rules are in, while they are on their way", async () => {
  let arrive!: () => void, open = false
  void openWhenStyled(() => new Promise(done => { arrive = () => done(noRules) }), turn).then(() => { open = true })
  await turn(); await turn()
  assert.equal(open, false)
  arrive()
  await turn()
  assert.equal(open, true)
})

test("3102: rules that fail to arrive do not keep a surface shut, and are tried again until they are in", async () => {
  let loads = 0, loadsWhenOpen = 0, next: (() => void) | undefined
  const waits = () => new Promise<void>(done => { next = done })
  void openWhenStyled(async () => { if (++loads < 4) throw lost(); return noRules }, waits).then(() => { loadsWhenOpen = loads })
  await turn()
  assert.deepEqual([loads, loadsWhenOpen], [1, 1], "open after the first failure")
  for (let again = 0; again < 3; again++) { next!(); await turn() }
  assert.equal(loads, 4)
})

test("3102: rules whose request never ends do not keep a surface shut", async () => {
  await openWhenStyled(() => new Promise(() => {}), turn, 20)
})

test("3102: a load of a surface asks for its file and the rules at once, and answers when both are in", async () => {
  const order: string[] = []
  let arrive!: () => void, installed = false
  const ready = new Promise<void>(done => { arrive = () => { installed = true; done() } })
  const load = withPressStyles(async () => { order.push("file"); return { surface: 1 } }, () => { order.push("rules"); return ready }, () => installed)
  const answer = load().then(() => order.push("open"))
  await turn()
  assert.deepEqual(order.slice(0, 2), ["rules", "file"])
  assert.ok(!order.includes("open"), "not open before the rules")
  arrive(); await answer
  assert.equal(order.at(-1), "open")
})

test("3102: a surface whose file comes only at the second try still waits for the rules", async () => {
  let arrive!: () => void, installed = false, open = false
  const ready = new Promise<void>(done => { arrive = () => { installed = true; done() } })
  void loadDeferredChunkWithRetry(withPressStyles(async () => { throw lost() }, () => ready, () => installed), { wait: async () => {}, origin: "https://host", importUrl: async () => ({}) }).then(() => { open = true })
  await turn(); await turn()
  assert.equal(open, false)
  arrive(); await turn()
  assert.equal(open, true)
})

test("3102: the tries for rules that never come get slower, and a press or the network coming back tries at once", async () => {
  assert.deepEqual([1, 2, 3, 5, 6, 40].map(pressStylesPause), [2_000, 4_000, 8_000, 32_000, 60_000, 60_000])
  for (const name of ["pointerdown", "online"]) {
    const page = new EventTarget()
    let again = false
    void untilNextTry(6, page as unknown as Window).then(() => { again = true })
    await turn()
    assert.equal(again, false)
    page.dispatchEvent(new Event(name)); await turn()
    assert.equal(again, true, name)
  }
})

// The split shell, built as the web app is built. Cloud builds twice and the second time reads each module that is loaded later
// from its file, to put an import of the start in front of it (apps/web/src/build.ts): `readsAgain` does the same. A define that is an
// object, as Cloud's setup addresses are, is a module of its own that the bundler puts into every file with code.
async function splitShell(readsAgain: boolean) {
  const { stylesPlugin, stylesPluginAfterStart } = await import(new URL("../../build.mjs", import.meta.url).href)
  const entry = fileURLToPath(new URL("index.js", import.meta.url))
  const options = { entryPoints: [entry], bundle: true, splitting: true, format: "esm", platform: "browser", packages: "external", loader: { ".css": "text" }, write: false, metafile: true, outdir: join(dirname(entry), "unwritten"), define: { __CHARIOX_TEST_OBJECT__: '{"address":"x"}' }, logLevel: "silent" } satisfies BuildOptions
  const first = await build({ ...options, plugins: [stylesPlugin] })
  if (!readsAgain) return first
  const later = new Set(Object.values(first.metafile.inputs).flatMap(input => input.imports).filter(next => next.kind === "dynamic-import" && !next.external).map(next => resolve(next.path)))
  const startFirst: Plugin = { name: "start-first", setup(builder) {
    builder.onLoad({ filter: /\.js$/ }, async ({ path }) => later.has(path) ? { contents: `import ${JSON.stringify(entry)}\n${readFileSync(path, "utf8")}`, loader: "js", resolveDir: dirname(path) } : undefined)
  } }
  return build({ ...options, plugins: [startFirst, stylesPluginAfterStart(entry)] })
}

for (const readsAgain of [false, true]) test(`3102: a split build${readsAgain ? " that reads lazy modules again, as Cloud's does," : ""} keeps the rules, never imports them statically, and no file of it waits at its top level`, async () => {
  const { metafile, outputFiles } = await splitShell(readsAgain)
  const outputs = metafile.outputs
  const holding = (input: string) => Object.keys(outputs).filter(name => input in outputs[name]!.inputs)
  const [rules, ...moreRules] = holding("chariox-press-rules:press-style-pieces")
  assert.ok(rules && !moreRules.length, "one file holds the rules")
  assert.ok(outputFiles.find(file => file.path.endsWith(basename(rules)))!.text.includes(".model-chooser-menu"), "the rules are in it")
  const imported = (name: string) => outputs[name]!.imports.filter(next => next.kind === "import-statement" && !next.external).map(next => next.path)
  assert.deepEqual(Object.keys(outputs).filter(name => imported(name).includes(rules)), [], "a browser remembers a failed static import for as long as the page lives")
  if (readsAgain) {
    const start = new Set([Object.keys(outputs).find(name => outputs[name]!.entryPoint?.endsWith("/terminal-os/index.js"))!])
    for (const name of start) for (const next of imported(name)) start.add(next)
    // Every late file imports the start; with a single one that does not, what it shares with the start becomes a file of its own.
    assert.equal(start.size, 2, `the entry and the start's code in one file, found: ${[...start].map(name => basename(name)).join(", ")}`)
  }

  const press = new Set(modules.filter(module => module.press).map(module => module.name.replace(/\.tsx?$/, ".js")))
  const dist = fileURLToPath(new URL("../", import.meta.url))
  const surfaces = Object.keys(metafile.inputs).filter(name => press.has(relative(dist, resolve(name))))
  assert.ok(surfaces.length > 40, `the surfaces are in the build (${surfaces.length} found)`)
  // Safari fails an import when two files that load at the same time share one that waits (WebKit bug 242740). A script that is not
  // a module cannot wait at its top level, so each file is read as one, its imports and exports taken off.
  for (const file of outputFiles) {
    const waits = await transform(file.text, { format: "iife", loader: "js", logLevel: "silent" }).then(() => "", (error: Error) => error.message)
    assert.equal(waits, "", `${basename(file.path)} waits at its top level`)
  }
})

test("3102: a single-file build waits for nothing and has the whole sheets", async () => {
  const { stylesPlugin } = await import(new URL("../../build.mjs", import.meta.url).href)
  const resolveDir = fileURLToPath(new URL(".", import.meta.url))
  // An iife cannot wait at its top level, so this build fails if a press surface comes to need that.
  const { outputFiles } = await build({ stdin: { contents: 'export { ModelChooser } from "./model-chooser.js"\nexport { mountShellSheets } from "./shell-sheets.js"', resolveDir }, bundle: true, format: "iife", globalName: "shell", platform: "browser", loader: { ".css": "text" }, define: { "process.env.NODE_ENV": '"production"' }, write: false, plugins: [stylesPlugin], logLevel: "silent" })
  const shell = new Function(`${outputFiles[0]!.text}; return shell`)()
  const unmount = shell.mountShellSheets(document)
  const mounted = [...document.head.querySelectorAll("style")].map(sheet => sheet.textContent).join("")
  for (const sheet of await sheets()) assert.ok(mounted.includes(sheet), "a mounted sheet is the whole sheet")
  unmount()
})

test("3102: a built shell starts without the waiting rules and has the same sheets once a surface brings them", async () => {
  const { stylesPlugin } = await import(new URL("../../build.mjs", import.meta.url).href)
  const resolveDir = fileURLToPath(new URL(".", import.meta.url))
  const { outputFiles } = await build({ stdin: { contents: 'export { mountShellSheets } from "./shell-sheets.js"\nexport const load = () => import("./press-styles.js")', resolveDir }, bundle: true, format: "esm", platform: "browser", write: false, plugins: [stylesPlugin], logLevel: "silent" })
  const shell = await import("data:text/javascript;base64," + Buffer.from(outputFiles[0]!.contents).toString("base64"))
  const base = () => [...document.head.querySelectorAll("style")].map(sheet => sheet.textContent).join("")
  const full = await sheets()

  const unmount = shell.mountShellSheets(document)
  assert.ok(!base().includes(".model-chooser-menu"), "the model chooser's rules are not in the first package's sheets")
  assert.ok(base().length < full.join("").length - 38_000, "the first package is at least 38,000 characters of rules lighter")
  const fonts = [...document.head.querySelectorAll("style")].filter(sheet => sheet.textContent!.includes("@font-face"))
  const [fontRules] = fonts.map(sheet => sheet.firstChild)
  assert.equal(fonts.length, 1)
  await shell.load()
  assert.ok(fontRules && fonts[0]!.firstChild === fontRules && !fonts[0]!.textContent!.includes(".terminal-os"), "the sheet with the font rules is left alone, or the browser loads the fonts again")
  for (const sheet of full) assert.ok(base().includes(sheet), "a mounted sheet is the whole sheet again")
  unmount()

  const later = shell.mountShellSheets(document)
  for (const sheet of full) assert.ok(base().includes(sheet), "a shell mounted afterwards starts whole")
  later()
})

test("3102: a secret page that opened without the late rules gets them when they come", async () => {
  const { stylesPlugin } = await import(new URL("../../build.mjs", import.meta.url).href)
  const resolveDir = fileURLToPath(new URL(".", import.meta.url)), out = mkdtempSync(join(tmpdir(), "press-styles-"))
  try {
    await build({ stdin: { contents: 'export { startSecretPage } from "./secret-page.js"\nexport { pressStylesReady } from "./press-ready.js"', resolveDir }, bundle: true, splitting: true, format: "esm", platform: "browser", loader: { ".css": "text" }, define: { "process.env.NODE_ENV": '"production"' }, outExtension: { ".js": ".mjs" }, outdir: out, plugins: [stylesPlugin], logLevel: "silent" })
    const built = await import(pathToFileURL(join(out, "stdin.mjs")).href)
    const app = document.createElement("div")
    app.id = "app"
    document.body.append(app)
    const quiet = { subscribe: () => () => {} }
    const navigator = { openViewLink: () => { throw new Error("no kernel here") }, directoryPhase: { ...quiet, get: () => ({ state: "loading" }) }, kernels: { ...quiet, get: () => ({ byId: {}, order: [] }) } }
    const styles = () => [...document.head.querySelectorAll("style")].map(sheet => sheet.textContent).join("")
    const before = styles()
    const close = built.startSecretPage(document, { navigator, kernelId: "k1", interactionId: "i1", look: builtInLook("neutral") })
    assert.ok(!styles().includes(".secret-key-paste"), "it opened before the rules")
    await built.pressStylesReady()
    assert.ok(styles().includes(".secret-key-paste"), "the rules reach the open page")
    close()
    assert.equal(styles(), before, "and it takes its sheets away")
    app.remove()
  } finally { rmSync(out, { recursive: true, force: true }) }
})
