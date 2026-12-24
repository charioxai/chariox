// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { copyFile, mkdir, rm, writeFile } from "node:fs/promises"
import { basename, join } from "node:path"
import { build } from "esbuild"
import { phoneMediaQuery, skinFirstPaintScript } from "@chariox/terminal-os-model"
import { buildShellAssets, standaloneStylesPlugin } from "@chariox/ui-shell/build"

const output = join(import.meta.dirname, "dist")
const assets = join(output, "assets")
await rm(output, { recursive: true, force: true })
await mkdir(assets, { recursive: true })
for (const name of ["LICENSE", "THIRD_PARTY_LICENSES.md"]) await copyFile(join(import.meta.dirname, "../..", name), join(output, name))
const { define, stylesUrl } = await buildShellAssets(assets, { standalone: true })
const result = await build({
  entryPoints: [join(import.meta.dirname, "src/main.ts")],
  outdir: assets,
  bundle: true, splitting: true, minify: true, metafile: true, format: "esm", platform: "browser", target: "es2022",
  entryNames: "[name].[hash]", chunkNames: "part.[hash]", define, plugins: [standaloneStylesPlugin],
})
const entry = Object.entries(result.metafile.outputs).find(([, output]) => output.entryPoint?.endsWith("src/main.ts"))
if (!entry) throw new Error("Missing UI entry")
const startReload = await build({ entryPoints: [join(import.meta.dirname, "src/start-reload-inline.ts")], bundle: true, minify: true, write: false, format: "iife", platform: "browser", target: "es2022" })
// The start asks for these one after the other. Named by the page they come at once, and none of them runs before it is asked for.
// They are named only when the browser has drawn its first picture: read before it, they would hold back the plain background on a slow phone.
const outputs = result.metafile.outputs
const partOf = source => Object.keys(outputs).find(path => outputs[path].entryPoint?.endsWith(source)) ?? (() => { throw new Error(`Missing part ${source}`) })()
const withImports = (path, found = new Set()) => {
  if (found.has(path)) return found
  found.add(path)
  for (const { path: next, kind, external } of outputs[path].imports) if (kind === "import-statement" && !external) withImports(next, found)
  return found
}
const always = new Set([...withImports(entry[0]), ...withImports(partOf("src/mount.tsx"))])
const phone = new Set(["terminal-os/phone-bar.js", "terminal-os/phone-prompt-layout.js"].flatMap(source => [...withImports(partOf(source))]).filter(path => !always.has(path)))
const named = (paths, media) => [...paths].filter(path => path !== entry[0]).map(path => [`./assets/${basename(path)}`, media])
const firstFiles = `requestAnimationFrame(()=>setTimeout(()=>{for(const[file,media]of ${JSON.stringify([...named(always, ""), ...named(phone, phoneMediaQuery)])})if(matchMedia(media).matches){const link=document.createElement("link");link.rel="modulepreload";link.href=file;document.head.append(link)}}))`
await writeFile(join(output, "index.html"), [
  "<!doctype html>",
  '<html lang="en" data-route-shell="terminal" data-theme="dark" data-terminal-boot="pending">',
  '<head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no, interactive-widget=resizes-visual"><title>Chariox</title>',
  `<script data-chariox-document-script="skin">${skinFirstPaintScript()}</script>`,
  `<script data-chariox-document-script="start-reload">${startReload.outputFiles[0].text.trim()}</script>`,
  `<script data-chariox-document-script="first-files">${firstFiles}</script>`,
  `<link rel="stylesheet" href="${stylesUrl}"><script type="module" src="./assets/${basename(entry[0])}"></script></head>`,
  '<body><div id="app"><p data-terminal-boot-placeholder role="status">Opening Chariox…</p></div></body></html>',
].join("\n"))
