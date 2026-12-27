// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10/MP-11: the installer must give the pinned kernel Chromium its shared libraries.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { chmod, mkdir, mkdtemp, readFile, rename, rm, symlink, writeFile } from 'node:fs/promises'
import { existsSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

const script = resolve(dirname(fileURLToPath(import.meta.url)), '../deploy/local-linux/install-browser-dependencies.sh')
const sonames = ['libasound.so.2', 'libatk-1.0.so.0', 'libatk-bridge-2.0.so.0', 'libatspi.so.0', 'libcups.so.2', 'libgbm.so.1', 'libnspr4.so', 'libnss3.so', 'libxkbcommon.so.0', 'libXcomposite.so.1', 'libXdamage.so.1', 'libXrandr.so.2', 'libX11.so.6', 'libXext.so.6', 'libXtst.so.6']
const t64 = ['libasound2', 'libatk-bridge2.0-0', 'libatk1.0-0', 'libatspi2.0-0', 'libcups2', 'libglib2.0-0']

// pivot: 'present', 'in-extra' (Ubuntu 26.04: only util-linux-extra has it) or 'nowhere'.
async function fixture({ desktop, libraries, missing, a11y = true, pivot = 'present' }) {
  const root = await mkdtemp(join(tmpdir(), 'chariox-browser-deps-'))
  const bin = join(root, 'usr/bin')
  await mkdir(bin, { recursive: true })
  const put = async (path, body) => { await writeFile(path, body); await chmod(path, 0o755) }
  const state = join(root, 'libraries-installed'), calls = join(root, 'apt-calls'), updated = join(root, 'apt-updated')
  if (desktop) for (const name of ['Xvfb', 'openbox', 'bwrap', 'dbus-daemon', 'setxkbmap']) await put(join(bin, name), '#!/bin/sh\n')
  if (libraries) await writeFile(state, '')
  const sbin = join(root, 'usr/sbin')
  await mkdir(sbin, { recursive: true })
  if (pivot === 'present') await put(join(sbin, 'pivot_root'), '#!/bin/sh\n')
  const config = join(root, 'etc/at-spi2/accessibility.conf')
  await mkdir(dirname(config), { recursive: true })
  if (a11y) await writeFile(config, '<busconfig/>')
  await put(join(bin, 'python3'), '#!/bin/sh\nexit 0\n')
  // A fresh image has empty package lists: apt-cache learns the archive only after `apt-get update`.
  await put(join(bin, 'apt-cache'), `#!/bin/sh\n[ -e '${updated}' ] || exit 100\ncase "$2" in ${[...t64.map(name => `${name}t64`), ...(pivot === 'in-extra' ? ['util-linux-extra'] : [])].join('|')}) exit 0 ;; *) exit 100 ;; esac\n`)
  await put(join(bin, 'apt-get'), `#!/bin/sh
echo "$@" >> '${calls}'
[ "$1" = update ] && : > '${updated}'
if [ "$1" = install ]; then
  for name in Xvfb openbox bwrap dbus-daemon setxkbmap; do : > '${bin}'/$name; chmod 755 '${bin}'/$name; done
  : > '${state}'
  : > '${config}'
  case " $* " in *' util-linux-extra '*) : > '${sbin}/pivot_root'; chmod 755 '${sbin}/pivot_root' ;; esac
fi
`)
  await put(join(root, 'ldconfig'), `#!/bin/sh\n[ -e '${state}' ] && printf '%s\\n' ${sonames.filter(name => name !== missing).map(name => `'\t${name} (libc6,x86-64) => /usr/lib/${name}'`).join(' ')}\nexit 0\n`)
  return { root, calls, ldconfig: join(root, 'ldconfig') }
}
const run = (f, ...args) => spawnSync('bash', [script, ...args], { encoding: 'utf8', env: { PATH: '/usr/bin:/bin', CHARIOX_LOCAL_INSTALL_ROOT: f.root, CHARIOX_LOCAL_INSTALL_LDCONFIG: f.ldconfig } })

test('--check only looks: it says what is missing by its exit code and calls no package manager', async () => {
  for (const [state, status] of [[{ desktop: true, libraries: true }, 0], [{ desktop: false, libraries: true }, 1], [{ desktop: true, libraries: false }, 1]]) {
    const f = await fixture(state)
    try {
      assert.equal(run(f, '--check').status, status, JSON.stringify(state))
      assert(!existsSync(f.calls))
    } finally { await rm(f.root, { recursive: true, force: true }) }
  }
})

// Debian gives an ordinary user a PATH without /usr/sbin and /sbin, where ldconfig is.
test('--check finds ldconfig for a user whose PATH has no sbin folder', async () => {
  for (const folder of ['usr/sbin', 'sbin']) {
    const f = await fixture({ desktop: true, libraries: true })
    try {
      await mkdir(join(f.root, folder), { recursive: true })
      await rename(f.ldconfig, join(f.root, folder, 'ldconfig'))
      // nothing else named ldconfig may answer in its place
      await mkdir(join(f.root, 'path'))
      for (const name of ['bash', 'grep', 'cat']) await symlink(`/usr/bin/${name}`, join(f.root, 'path', name))
      const look = spawnSync('/usr/bin/bash', [script, '--check'], { encoding: 'utf8', env: { PATH: join(f.root, 'path'), CHARIOX_LOCAL_INSTALL_ROOT: f.root } })
      assert.equal(look.status, 0, look.stderr)
    } finally { await rm(f.root, { recursive: true, force: true }) }
  }
})

// Row 2315: the kernel bundles its own python-xlib 0.33 (python-xlib.zip), so Ubuntu 22.04 / Debian 11
// (system python3-xlib 0.29 without Xlib.ext.res) are ready as long as PIL, gi and pyatspi load.
const probe = /-c '([^']+)' >\/dev\/null/.exec(readFileSync(script, 'utf8'))[1]
test('a system with Ubuntu 22.04 python3-xlib 0.29 (no Xlib.ext.res) is ready, while missing system PIL/gi/pyatspi still fails', async () => {
  for (const [missingSystem, status] of [[false, 0], [true, 1]]) {
    const f = await fixture({ desktop: true, libraries: true })
    try {
      const lib = join(f.root, 'python')
      for (const name of ['Xlib/__init__', 'Xlib/ext/__init__', 'PIL/__init__', 'PIL/Image', 'gi/__init__', 'gi/repository/__init__', 'gi/repository/GLib', 'gi/repository/Gio', ...(missingSystem ? [] : ['pyatspi'])]) {
        await mkdir(dirname(join(lib, name)), { recursive: true }); await writeFile(join(lib, `${name}.py`), '')
      }
      await writeFile(join(f.root, 'usr/bin/python3'), `#!/bin/sh\nfor code; do :; done\nexec /usr/bin/python3 -I -S -B -c 'import sys; sys.path.insert(0, "${lib}"); exec(sys.argv[1])' "$code"\n`)
      assert.equal(run(f, '--check').status, status)
      const installed = run(f)
      assert.equal(installed.status, status, installed.stderr)
      if (missingSystem) assert.match(installed.stderr, /^This system's packages are too old for the Browser \(ModuleNotFoundError: No module named 'pyatspi'\)\.$/m)
    } finally { await rm(f.root, { recursive: true, force: true }) }
  }
})
test('the look at Python covers every system import and the bundled python-xlib.zip covers every Xlib helper import', () => {
  const repository = resolve(dirname(script), '../..'), docker = join(repository, 'apps/kernel/slice-linux-docker/docker')
  const assets = readFileSync(join(repository, 'apps/kernel/state/src/runtime/kernel_browser_assets.rs'), 'utf8')
  const helpers = [...new Set(assets.match(/[a-z0-9_-]+\.py(?=")/g))]
  assert.ok(helpers.includes('x11-keymap-fence.py') && helpers.includes('native-computer.py'), helpers.join())
  assert.ok(assets.includes('"python-xlib.zip"'), 'kernel_browser_assets.rs must embed python-xlib.zip')
  const names = code => spawnSync('/usr/bin/python3', ['-I', '-c', `import ast, sys
for n in ast.walk(ast.parse(sys.stdin.read())):
    if isinstance(n, ast.Import): print(*(a.name for a in n.names), sep="\\n")
    if isinstance(n, ast.ImportFrom) and n.module: print(*(n.module + "." + a.name for a in n.names), sep="\\n")`], { input: code, encoding: 'utf8' }).stdout.split('\n').filter(name => /^(Xlib|PIL|gi|pyatspi)\b/.test(name))
  const looked = names(probe), needed = new Set(helpers.flatMap(name => names(readFileSync(join(docker, name), 'utf8'))))
  const xlibNeeded = [...needed].filter(name => name === 'Xlib' || name.startsWith('Xlib.'))
  const systemNeeded = [...needed].filter(name => !(name === 'Xlib' || name.startsWith('Xlib.')))
  assert.ok(xlibNeeded.includes('Xlib.ext.res'))
  assert.deepEqual(systemNeeded.filter(name => !looked.includes(name)), [])
  const zipPath = join(docker, 'python-xlib.zip')
  const zipImport = spawnSync('/usr/bin/python3', ['-I', '-S', '-B', '-c', `import importlib, sys
sys.path.insert(0, sys.argv[1])
for name in sys.argv[2:]:
    mod = importlib.import_module(name)
    assert sys.argv[1] in getattr(mod, '__file__', ''), f'{name} did not load from {sys.argv[1]}: {getattr(mod, "__file__", None)}'
`, zipPath, ...xlibNeeded], { encoding: 'utf8' })
  assert.equal(zipImport.status, 0, zipImport.stderr)
})

test('a fresh server image with the desktop tools but no Chromium libraries and empty APT lists installs them (t64 names resolved after update)', async () => {
  const f = await fixture({ desktop: true, libraries: false })
  try {
    const result = run(f)
    assert.equal(result.status, 0, result.stderr)
    assert(existsSync(f.calls), 'apt was never invoked although Chromium cannot load its libraries')
    const install = (await readFile(f.calls, 'utf8')).split('\n').find(line => line.startsWith('install'))
    for (const name of ['libasound2t64', 'libatk-bridge2.0-0t64', 'libatk1.0-0t64', 'libatspi2.0-0t64', 'libcups2t64', 'libglib2.0-0t64', 'libxcomposite1', 'libxdamage1', 'libnss3', 'libxtst6', 'python3-gi', 'python3-pyatspi']) assert(install.split(' ').includes(name), name)
  } finally { await rm(f.root, { recursive: true, force: true }) }
})

test('nothing is installed when the desktop tools and Chromium libraries are already present', async () => {
  const f = await fixture({ desktop: true, libraries: true })
  try {
    const result = run(f)
    assert.equal(result.status, 0, result.stderr)
    assert.match(result.stdout, /unchanged system browser dependencies/)
    assert(!existsSync(f.calls))
  } finally { await rm(f.root, { recursive: true, force: true }) }
})

test('a bare image installs both the desktop tools and the libraries', async () => {
  const f = await fixture({ desktop: false, libraries: false })
  try {
    const result = run(f)
    assert.equal(result.status, 0, result.stderr)
    const install = (await readFile(f.calls, 'utf8')).split('\n').find(line => line.startsWith('install'))
    assert(install.includes('xvfb') && install.includes('libasound2t64'))
  } finally { await rm(f.root, { recursive: true, force: true }) }
})

// MP-08/MP-10: old installations can have every Chromium dependency except Xtst.
test('an existing Chromium installation without libXtst installs the native display libraries', async () => {
  const f = await fixture({ desktop: true, libraries: true, missing: 'libXtst.so.6' })
  try {
    const result = run(f)
    assert(existsSync(f.calls), 'the missing native display dependency must trigger installation')
    const calls = await readFile(f.calls, 'utf8')
    assert.match(calls, /libxtst6/)
    // This stub deliberately keeps the library missing after apt completes.
    assert.equal(result.status, 1)
    assert.match(result.stderr, /dependencies still missing/)
  } finally { await rm(f.root, { recursive: true, force: true }) }
})

test('a desktop with all libraries still installs the AT-SPI bus service', async () => {
  const f = await fixture({ desktop: true, libraries: true, a11y: false })
  try {
    const result = run(f)
    assert.equal(result.status, 0, result.stderr)
    assert(existsSync(f.calls), 'owned desktop cannot start without the AT-SPI bus configuration')
    const install = (await readFile(f.calls, 'utf8')).split('\n').find(line => line.startsWith('install'))
    assert(install.split(' ').includes('at-spi2-core'))
  } finally { await rm(f.root, { recursive: true, force: true }) }
})

// Row 2089: a lean Ubuntu 26.04 has util-linux without pivot_root, which prepares the browser's private root.
test('a system without pivot_root installs util-linux-extra where the archive has it', async () => {
  const f = await fixture({ desktop: true, libraries: true, pivot: 'in-extra' })
  try {
    const result = run(f)
    assert.equal(result.status, 0, result.stderr)
    assert(existsSync(f.calls), 'the browser cannot start without pivot_root')
    const install = (await readFile(f.calls, 'utf8')).split('\n').find(line => line.startsWith('install'))
    assert(install.split(' ').includes('util-linux-extra'))
  } finally { await rm(f.root, { recursive: true, force: true }) }
})

test('a system that has pivot_root is not given util-linux-extra', async () => {
  const f = await fixture({ desktop: false, libraries: false })
  try {
    assert.equal(run(f).status, 0)
    assert.doesNotMatch(await readFile(f.calls, 'utf8'), /util-linux-extra/)
  } finally { await rm(f.root, { recursive: true, force: true }) }
})

test('when no package brings pivot_root the message names it', async () => {
  const f = await fixture({ desktop: true, libraries: true, pivot: 'nowhere' })
  try {
    const result = run(f)
    assert.equal(result.status, 1)
    assert.doesNotMatch(await readFile(f.calls, 'utf8'), /util-linux-extra/)
    assert.match(result.stderr, /pivot_root is still missing/)
  } finally { await rm(f.root, { recursive: true, force: true }) }
})

test('without APT the message names pivot_root', async () => {
  const f = await fixture({ desktop: true, libraries: true, pivot: 'nowhere' })
  try {
    await rm(join(f.root, 'usr/bin/apt-get'))
    const result = run(f)
    assert.equal(result.status, 1)
    assert.match(result.stderr, /pivot_root/)
  } finally { await rm(f.root, { recursive: true, force: true }) }
})
