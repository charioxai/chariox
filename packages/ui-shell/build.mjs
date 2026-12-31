// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Build the same lazy renderers and isolated documents for every browser shell.
import { createHash } from "node:crypto"
import { cp, mkdir, readFile, readdir, writeFile } from "node:fs/promises"
import { basename, dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { build, transform } from "esbuild"
import { renderHostDocument, TRUSTED_HOST_CSP } from "@chariox/app-view-host/document.mjs"
import { visualHostDocument } from "./dist/terminal-os/visual-host.js"
import { terminalOsStylesBeforeWorkflows, terminalOsStylesAfterWorkflows } from "./dist/terminal-os/styles.js"
import { splitPressRules } from "./dist/terminal-os/press-rules.js"
import { stylesheet } from "./dist/styles.js"

const root = dirname(fileURLToPath(import.meta.url))
const source = join(root, "src")
const bundle = { bundle: true, minify: true, target: "es2022", platform: "browser", format: "esm", write: false }
const digest = bytes => createHash("sha256").update(bytes).digest("hex").slice(0, 16)

async function asset(dir, name, extension, bytes) {
  const file = name + "." + digest(bytes) + "." + extension
  await writeFile(join(dir, file), bytes)
  return "/assets/" + file
}

async function renderer(dir, name, entry) {
  const result = await build({ ...bundle, entryPoints: [join(source, entry)], loader: { ".css": "text" } })
  return asset(dir, name, "js", result.outputFiles[0].contents)
}

async function hosts(dir) {
  const host = fileURLToPath(import.meta.resolve("@chariox/app-view-host/host.mjs"))
  const runtime = await build({ ...bundle, entryPoints: [host], format: "iife" })
  const script = runtime.outputFiles[0].text
  const apps = join(dir, "app-view-host")
  const visual = join(dir, "visual-host")
  await mkdir(apps, { recursive: true })
  await mkdir(visual, { recursive: true })
  for (const file of ["client.mjs", "call-bridge.mjs"]) await cp(join(dirname(host), file), join(apps, file))
  await writeFile(join(apps, "host.html"), renderHostDocument(script))
  await writeFile(join(apps, "trusted-host.html"), renderHostDocument(script, TRUSTED_HOST_CSP))
  await writeFile(join(visual, "host.html"), visualHostDocument())
}

async function presenter(dir) {
  const base = join(root, "../../apps/browser-display")
  const { browserDisplayModules } = JSON.parse(await readFile(join(root, "package.json"), "utf8"))
  const modules = new Map()
  for (const name of browserDisplayModules) modules.set(name, await readFile(join(base, name)))
  // Keep the worker siblings relative to the presenter, with a new directory
  // whenever any of those immutable files changes.
  const result = await build({ ...bundle, entryPoints: [join(base, "presenter.mjs")] })
  modules.set("presenter.mjs", result.outputFiles[0].contents)
  const hash = createHash("sha256")
  for (const [file, bytes] of modules) hash.update(file).update("\0").update(bytes)
  const folder = "display-" + hash.digest("hex").slice(0, 16)
  await mkdir(join(dir, folder), { recursive: true })
  for (const [file, bytes] of modules) await writeFile(join(dir, folder, file), bytes)
  return "/assets/" + folder + "/presenter.mjs"
}

async function mathStyles(dir, standalone) {
  const dist = dirname(fileURLToPath(import.meta.resolve("katex")))
  const names = new Map()
  for (const file of await readdir(join(dist, "fonts"))) {
    if (!file.endsWith(".woff2")) continue
    const bytes = await readFile(join(dist, "fonts", file))
    const url = await asset(dir, file.slice(0, -6), "woff2", bytes)
    names.set(file, standalone ? "./" + basename(url) : url)
  }
  const css = (await readFile(join(dist, "katex.min.css"), "utf8"))
    .replace(/,url\(fonts\/[^)]+\.(?:woff|ttf)\) format\("(?:woff|truetype)"\)/g, "")
    .replace(/fonts\/([^()]+\.woff2)/g, (_, file) => names.get(file))
  return asset(dir, "katex", "css", css)
}

const minifyCss = async css => (await transform(css, { loader: "css", minify: true })).code

export async function buildShellAssets(dir, { standalone = false } = {}) {
  // Dynamic imports resolve beside the scripts in assets/. Links and the
  // display worker resolve from the page one directory above them.
  const pageUrl = url => standalone ? "." + url : url
  const moduleUrl = url => JSON.stringify(standalone ? "./" + basename(url) : url)
  await cp(join(source, "assets"), dir, { recursive: true })
  await hosts(dir)
  const define = {
    __CHARIOX_BROWSER_DISPLAY_PRESENTER_URL__: JSON.stringify(pageUrl(await presenter(dir))),
    __CHARIOX_MATH_STYLESHEET_URL__: JSON.stringify(pageUrl(await mathStyles(dir, standalone))),
    __CHARIOX_MATH_RENDERER_URL__: moduleUrl(await renderer(dir, "math", "markdown/math-renderer-chunk.ts")),
    __CHARIOX_CODE_HIGHLIGHTER_URL__: moduleUrl(await renderer(dir, "highlighter", "markdown/code-highlighter-chunk.ts")),
    __CHARIOX_MERMAID_RENDERER_URL__: moduleUrl(await renderer(dir, "mermaid", "markdown/mermaid-renderer-chunk.ts")),
    __CHARIOX_TERMINAL_EMULATOR_URL__: moduleUrl(await renderer(dir, "emulator", "terminal-os/room-terminal-emulator-chunk.ts")),
    __CHARIOX_LIVE_AUDIO_WORKLET_URL__: JSON.stringify(pageUrl(await renderer(dir, "live-audio-worklet", "terminal-os/data/live-audio-capture-worklet.ts"))),
  }
  if (standalone) Object.assign(define, {
    __CHARIOX_LANDSCAPE_BASE__: JSON.stringify("./assets/landscapes/"),
    __CHARIOX_SHELL_FONT_BASE__: JSON.stringify("./assets/fonts/"),
    __CHARIOX_VISUAL_HOST_URL__: JSON.stringify("./visual-host/host.html"),
    __CHARIOX_APP_HOST_BASE__: JSON.stringify("./assets/app-view-host/"),
  })
  const stylesUrl = pageUrl(await asset(dir, "styles", "css", await minifyCss(stylesheet)))
  return { define, stylesUrl }
}

export const stylesPlugin = shellStylesPlugin(false)
/** The same for a split build whose late files import its start (Cloud's), so that the bundler keeps the start in one file. */
export const stylesPluginAfterStart = start => shellStylesPlugin(false, start)
export const standaloneStylesPlugin = shellStylesPlugin(true)

function shellStylesPlugin(standalone, start) {
  const inline = css => minifyCss(standalone ? css.replaceAll("url(/assets/", "url(./assets/").replaceAll('url("/assets/', 'url("./assets/') : css)
  // The two base sheets without the rules of the press-opened surfaces, and those rules (press-rules.ts).
  let split
  const base = () => split ??= Promise.all([terminalOsStylesBeforeWorkflows, terminalOsStylesAfterWorkflows].map(async css => splitPressRules(await inline(css))))
  return {
    name: "minify-shell-styles",
    setup(builder) {
      builder.onLoad({ filter: /\/terminal-os\/styles\.js$/ }, async args => {
        if (args.path !== join(root, "dist/terminal-os/styles.js")) return
        const [before, after] = await base()
        // No export of the whole sheet: it is whole only once the press-opened surfaces' rules are in (shell-sheets.js puts them in).
        return { contents: [
          "export const terminalOsStylesBeforeWorkflows = " + JSON.stringify(before.kept),
          "export const terminalOsStylesAfterWorkflows = " + JSON.stringify(after.kept),
        ].join("\n") }
      })
      // The rules of the press-opened surfaces are written here, under a name of their own: a caller's build steps that read a module's
      // file (Cloud's does, for each one loaded later) would otherwise put the unbuilt file, with no rules, in their place.
      const rules = "chariox-press-rules", ours = name => join(root, "dist/terminal-os", name)
      builder.onResolve({ filter: /(^|\/)press-style(s|-pieces)(\.js)?$/ }, async args => {
        if (args.pluginData === rules) return
        const found = await builder.resolve(args.path, { resolveDir: args.resolveDir, kind: args.kind, importer: args.importer, pluginData: rules })
        if (found.errors.length) return { errors: found.errors }
        if (found.path === ours("press-style-pieces.js")) return { path: "press-style-pieces", namespace: rules }
        // Split chunks are fetched one by one, and a failed static import stays failed. So there press-ready.js fetches the rules, and
        // a surface's import of press-styles.js brings nothing new: it leads to shell-sheets.js, which the shell has.
        if (found.path === ours("press-styles.js") && builder.initialOptions.splitting) return { path: ours("shell-sheets.js") }
      })
      // This file is loaded late too, and the caller cannot put its import of the start in front: a single late file without it, and the
      // bundler cuts what that file shares with the start (its own helpers, the defines) into a second file of the first package.
      builder.onLoad({ filter: /.*/, namespace: rules }, async () => ({
        contents: (start ? "import " + JSON.stringify(start) + "\n" : "") + "export const pressStylePieces = " + JSON.stringify((await base()).map(sheet => sheet.pieces)),
        resolveDir: root,
      }))
    },
  }
}
