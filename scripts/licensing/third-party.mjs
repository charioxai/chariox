#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

// Writes THIRD_PARTY_LICENSES.md, which every release package carries: the
// licence texts of the Rust crates in each shipped binary, of the npm packages
// behind the compiled CLI and the UI, and of the native code they link.
//
//   pnpm install --frozen-lockfile --force --ignore-scripts
//   node scripts/licensing/third-party.mjs [--check]
//
// --force installs the optional packages of every platform, so every host
// writes the same file.
import { execFileSync } from 'node:child_process'
import { existsSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { licenceTexts, npmPackage, renderNotices } from './licence-texts.mjs'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const output = join(root, 'THIRD_PARTY_LICENSES.md')
const targets = ['x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu', 'aarch64-apple-darwin']
const shippedCrates = ['chariox-kernel', 'chariox-relay', 'chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker']
const shippedPackages = ['@chariox/cli', '@chariox/ui']
const maxBuffer = 1 << 30

const storedText = name => readFileSync(join(root, 'scripts/licensing/native', name), 'utf8').replace(/^<!-- SPDX-.* -->\n/gm, '').trim()
const standardLicenceText = name => readFileSync(join(root, 'LICENSES', `${name}.txt`), 'utf8').trim()
// Published without their text in the crate; upstream's text is stored here.
const upstreamTexts = { ittapi: 'ittapi.txt', 'ittapi-sys': 'ittapi.txt' }
// The Linux desktop image installs these; its lock file pins them.
const { selkies, pixelflux, pcmflux } = JSON.parse(readFileSync(join(root, 'apps/kernel/slice-linux-docker/selkies.lock.json'), 'utf8'))
const [x264, ffmpeg] = ['x264', 'ffmpeg'].map(name => pixelflux.bundled_sources[name])
const desktop = [
  { name: 'Selkies, in the Linux desktop image', version: `commit ${selkies.revision}`, licence: selkies.license, source: 'https://github.com/selkies-project/selkies', file: 'selkies.md' },
  { name: 'pixelflux, in the Linux desktop image', version: `${pixelflux.version}, commit ${pixelflux.revision}`, licence: pixelflux.license, source: 'https://github.com/selkies-project/pixelflux', file: 'selkies.md' },
  { name: 'pcmflux, in the Linux desktop image', version: `${pcmflux.version}, commit ${pcmflux.revision}`, licence: pcmflux.license, source: 'https://github.com/selkies-project/pcmflux', file: 'selkies.md' },
  { name: 'x264, in pixelflux', version: `${x264.version}, commit ${x264.revision}`, licence: x264.license, source: 'https://code.videolan.org/videolan/x264', file: 'x264.md' },
  { name: 'FFmpeg libraries, in pixelflux', version: `${ffmpeg.version}, commit ${ffmpeg.revision}`, licence: ffmpeg.license, source: 'https://ffmpeg.org', file: 'ffmpeg.md' },
]
for (const { name, version, file } of desktop) {
  if (!storedText(file).includes(version)) throw new Error(`scripts/licensing/native/${file} does not cover ${name} ${version}; update it to the pinned sources`)
}
// Debian's packages carry their own copyright files in the image; its video libraries are named here too.
const [, snapshot] = readFileSync(join(root, 'apps/kernel/slice-linux-docker/docker/Dockerfile'), 'utf8').match(/^LABEL io\.chariox\.debian-snapshot="(\w+)"$/m)
if (!storedText('debian-video.md').includes(snapshot)) throw new Error(`scripts/licensing/native/debian-video.md does not cover the Debian snapshot ${snapshot}; update it from the packages in the image`)
const debian = [
  { name: 'x264 (libx264-164)', version: '2:0.164.3095+gitbaee400-3', licence: 'GPL-2.0-or-later', source: 'https://tracker.debian.org/pkg/x264' },
  { name: 'x265 (libx265-199)', version: '3.5-2+b1', licence: 'GPL-2.0-or-later', source: 'https://tracker.debian.org/pkg/x265' },
  { name: 'OpenH264 (libopenh264-7)', version: '2.3.1+dfsg-3+deb12u2', licence: 'BSD-2-Clause', source: 'https://tracker.debian.org/pkg/openh264' },
  { name: 'FFmpeg (libavcodec59, libavdevice59, libavfilter8, libavformat59, libavutil57, libpostproc56, libswresample4, libswscale6)', version: '7:5.1.8-0+deb12u1', licence: 'GPL-2.0-or-later', source: 'https://tracker.debian.org/pkg/ffmpeg' },
].map(entry => ({ ...entry, name: `${entry.name}, Debian's build in the Linux desktop image`, file: 'debian-video.md' }))
const inventory = new Set(storedText('slice-packages.md').split('\n').map(line => line.split(' · ')[0]))
const { dependencies } = JSON.parse(readFileSync(join(root, 'apps/kernel/slice-linux-docker/toolchain/package.json'), 'utf8'))
const requirements = readFileSync(join(root, 'apps/kernel/slice-linux-docker/selkies-runtime.requirements.txt'), 'utf8')
const pins = [...Object.entries(dependencies), ...Array.from(requirements.matchAll(/^(\S+?)==(\S+)/gm), match => match.slice(1))]
for (const [name, version] of pins) {
  if (!inventory.has(`${name} ${version}`)) throw new Error(`Rebuild the Linux desktop image and update scripts/licensing/native/slice-packages.md for ${name} ${version}`)
}
const libyuv = JSON.parse(readFileSync(join(root, 'apps/kernel/slice-linux-docker/display-codecs/libyuv.lock.json'), 'utf8'))
const native = [
  { name: 'x86-64 Linux desktop image packages', version: 'by installed version', licence: 'see package list', source: 'apps/kernel/slice-linux-docker/docker/Dockerfile', file: 'slice-packages.md' },
  ...desktop,
  ...debian,
  { name: 'Bun, the runtime inside chariox and chariox-setup', version: '1.4.2', licence: 'MIT, with LGPL-2.0 JavaScriptCore', source: 'https://github.com/oven-sh/bun/tree/bun-v1.4.2', file: 'bun.md' },
  { name: 'OpenH264, downloaded from Cisco on first use', version: '2.6.0', licence: 'BSD-2-Clause, with Cisco\'s AVC/H.264 conditions', source: 'https://www.openh264.org', file: 'openh264.txt' },
  { name: 'LobeHub icons, the Antigravity mark', version: '1.106.0', licence: 'MIT', source: 'https://github.com/lobehub/lobe-icons', file: 'lobe-icons.txt' },
  { name: 'Rust standard library', version: 'of the pinned toolchain', licence: 'MIT OR Apache-2.0', source: 'https://github.com/rust-lang/rust', file: 'rust-std.txt' },
  { name: 'libwebp', version: 'of the build system', licence: 'BSD-3-Clause', source: 'https://github.com/webmproject/libwebp', file: 'libwebp.txt' },
  { name: 'libyuv', version: `${libyuv.version}, commit ${libyuv.revision}`, licence: libyuv.license, source: 'https://chromium.googlesource.com/libyuv/libyuv', file: 'libyuv.txt' },
  { name: 'python-xlib, for the Linux Browser keyboard helper', version: '0.33 (Debian 0.33-5, pure Python 3)', licence: 'LGPL-2.1-or-later', source: 'https://github.com/python-xlib/python-xlib', file: 'python-xlib.txt' },
  { name: 'Piper, out-of-process TTS downloaded on first use (Linux and phone)', version: '2023.11.14-2', licence: 'MIT', source: 'https://github.com/rhasspy/piper/tree/2023.11.14-2', files: ['piper-espeak-ng.md'], standardTexts: ['MIT'] },
  { name: 'espeak-ng and espeak-ng-data, out-of-process TTS phonemizer (Linux, phone, and macOS)', version: 'Piper 2023.11.14-2 / sherpa-onnx v1.13.8 commit ed530aa113046142eb5115cf2fc9157854d0ffe1', licence: 'GPL-3.0-or-later', source: 'https://github.com/espeak-ng/espeak-ng', files: ['piper-espeak-ng.md'], standardTexts: ['GPL-3.0-or-later'] },
  { name: 'sherpa-onnx, out-of-process macOS TTS runtime downloaded on first use', version: 'v1.13.8', licence: 'Apache-2.0 (bundles GPL-3.0-or-later espeak-ng and MIT onnxruntime)', source: 'https://github.com/k2-fsa/sherpa-onnx/tree/v1.13.8', files: ['piper-espeak-ng.md'], standardTexts: ['Apache-2.0', 'GPL-3.0-or-later', 'MIT'] },
  { name: 'sherpa-onnx, out-of-process phone speech library downloaded on first use', version: '2.0.4', licence: 'Apache-2.0 (bundles MIT onnxruntime and LGPL-2.1-or-later alsa-lib)', source: 'https://github.com/k2-fsa/sherpa-onnx/tree/v2.0.4', files: ['sherpa-onnx-phone.md'], standardTexts: ['Apache-2.0', 'MIT', 'LGPL-2.1-or-later'] },
  { name: 'alsa-lib (libasound), bundled in the phone sherpa-onnx wheel', version: '2.0.0', licence: 'LGPL-2.1-or-later', source: 'https://github.com/alsa-project/alsa-lib', files: ['sherpa-onnx-phone.md'], standardTexts: ['LGPL-2.1-or-later'] },
  { name: 'NumPy, phone speech library dependency downloaded on first use', version: '2.5.5', licence: 'BSD-3-Clause', source: 'https://github.com/numpy/numpy/tree/v2.5.5', files: ['sherpa-onnx-phone.md'] },
].map(({ file, files, standardTexts = [], ...entry }) => ({
  ...entry,
  authors: [],
  texts: [...(file ? [storedText(file)] : (files ?? []).map(storedText)), ...standardTexts.map(standardLicenceText)],
}))

// Keep out-of-process speech runtime pins in sync with the shipped notice list (row 3278).
const voiceCatalogSource = readFileSync(join(root, 'apps/kernel/device/src/voice/catalog.rs'), 'utf8')
const dictationCatalogSource = readFileSync(join(root, 'apps/kernel/base/src/dictation/catalog.rs'), 'utf8')
const nativeSummary = native.map(entry => `${entry.name} ${entry.version} ${entry.source}`).join('\n')
for (const [, version] of voiceCatalogSource.matchAll(/rhasspy\/piper\/releases\/download\/([^/]+)\//g)) {
  if (!nativeSummary.includes(version)) throw new Error(`scripts/licensing/third-party.mjs is missing Piper ${version}`)
}
for (const [, version] of voiceCatalogSource.matchAll(/k2-fsa\/sherpa-onnx\/releases\/download\/(v[^/]+)\//g)) {
  if (!nativeSummary.includes(version)) throw new Error(`scripts/licensing/third-party.mjs is missing sherpa-onnx ${version}`)
}
for (const [, version] of dictationCatalogSource.matchAll(/sherpa_onnx-([0-9]+\.[0-9]+\.[0-9]+)-/g)) {
  if (!nativeSummary.includes(version)) throw new Error(`scripts/licensing/third-party.mjs is missing phone sherpa-onnx ${version}`)
}
for (const [, version] of dictationCatalogSource.matchAll(/numpy-([0-9]+\.[0-9]+\.[0-9]+)-/g)) {
  if (!nativeSummary.includes(version)) throw new Error(`scripts/licensing/third-party.mjs is missing phone NumPy ${version}`)
}

function rustPackages() {
  const found = new Map()
  for (const target of targets) {
    const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--locked', '--all-features', '--format-version', '1', '--filter-platform', target], { cwd: root, maxBuffer }))
    const packages = new Map(metadata.packages.map(entry => [entry.id, entry]))
    const nodes = new Map(metadata.resolve.nodes.map(node => [node.id, node]))
    const pending = metadata.packages.filter(entry => shippedCrates.includes(entry.name) && !entry.source).map(entry => entry.id)
    if (pending.length !== shippedCrates.length) throw new Error('A shipped crate is missing from the Cargo workspace')
    const seen = new Set()
    while (pending.length) {
      const id = pending.pop()
      if (seen.has(id)) continue
      seen.add(id)
      for (const dependency of nodes.get(id).deps) if (dependency.dep_kinds.some(({ kind }) => kind === null)) pending.push(dependency.pkg)
      const entry = packages.get(id)
      const directory = dirname(entry.manifest_path)
      // LICENSE covers first-party crates. patches/ holds upstream code.
      if (!entry.source && !directory.startsWith(join(root, 'patches'))) continue
      const upstream = upstreamTexts[entry.name]
      found.set(`${entry.name} ${entry.version}`, {
        name: entry.name, version: entry.version, licence: entry.license ?? 'see its text', authors: entry.authors,
        source: entry.repository ?? `https://crates.io/crates/${entry.name}`, texts: upstream ? [storedText(upstream)] : licenceTexts(directory),
      })
    }
  }
  return [...found.values()]
}

function npmPackages() {
  const filters = shippedPackages.flatMap(name => ['--filter', name])
  const projects = JSON.parse(execFileSync('pnpm', [...filters, 'list', '--prod', '--depth', 'Infinity', '--json'], { cwd: root, maxBuffer }))
  if (projects.length !== shippedPackages.length) throw new Error('A shipped npm project is missing from the pnpm workspace')
  const found = new Map()
  const visit = entry => {
    for (const dependency of Object.values({ ...entry.dependencies, ...entry.optionalDependencies })) {
      visit(dependency)
      if (found.has(dependency.path) || !dependency.path.includes('node_modules')) continue
      if (!existsSync(dependency.path)) throw new Error(`${dependency.path} is not installed; run pnpm install --frozen-lockfile --force --ignore-scripts`)
      found.set(dependency.path, npmPackage(dependency.path))
    }
  }
  projects.forEach(visit)
  // Peer variants install one version at several paths.
  return [...new Map([...found.values()].map(entry => [`${entry.name} ${entry.version}`, entry])).values()]
}

const text = renderNotices([
  '<!-- SPDX-' + 'FileCopyrightText: Upstream authors named in each text -->',
  '<!-- SPDX-' + 'License-Identifier: LicenseRef-Third-Party-Texts -->',
  'Third-party software in Chariox',
  '',
  'LICENSE covers Chariox itself. Its source is https://github.com/charioxai/chariox,',
  'at the commit the release manifest names. Chariox builds on the packages below.',
  'Each keeps its own licence; the numbers point to the texts that follow the lists.',
  'The display codec libraries carry their notices beside them, and built-in Apps',
  'carry theirs inside the App package.',
], [['Rust crates', rustPackages()], ['npm packages', npmPackages()], ['Native code and artwork', native]],
name => readFileSync(join(root, 'LICENSES', `${name}.txt`), 'utf8'))

if (!process.argv.includes('--check')) writeFileSync(output, text)
else if (!existsSync(output) || readFileSync(output, 'utf8') !== text) {
  console.error('THIRD_PARTY_LICENSES.md does not match the shipped dependencies. Run node scripts/licensing/third-party.mjs and commit the result.')
  process.exit(1)
}
