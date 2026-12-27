import assert from 'node:assert/strict'
import { generateKeyPairSync, sign, createHash } from 'node:crypto'
import { mkdtemp, readFile, rm, mkdir, writeFile, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'
import { execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { gzipSync } from 'node:zlib'
import { createMinimalLinuxElfFixture } from '../../scripts/lib/linux-elf-fixture.mjs'

const sha = bytes => `sha256:${createHash('sha256').update(bytes).digest('hex')}`
function ustarEntry(name, body, type = '0') {
  const header = Buffer.alloc(512)
  const data = Buffer.isBuffer(body) ? body : Buffer.from(body)
  header.write(name, 0, 100, 'utf8')
  header.write(type === '5' ? '0000755\0' : '0000644\0', 100, 8, 'ascii')
  header.write('0000000\0', 108, 8, 'ascii')
  header.write('0000000\0', 116, 8, 'ascii')
  header.write(`${(type === '5' ? 0 : data.length).toString(8).padStart(11, '0')}\0`, 124, 12, 'ascii')
  header.write('00000000000\0', 136, 12, 'ascii')
  header.fill(0x20, 148, 156)
  header.write(type, 156, 1, 'ascii')
  header.write('ustar\0', 257, 6, 'ascii')
  header.write('00', 263, 2, 'ascii')
  let sum = 0
  for (const byte of header) sum += byte
  header.write(`${sum.toString(8).padStart(6, '0')}\0 `, 148, 8, 'ascii')
  if (type === '5' || data.length === 0) return header
  const pad = (512 - (data.length % 512)) % 512
  return Buffer.concat([header, data, Buffer.alloc(pad)])
}
function gatewayArchive(entries = [
  ['agent-trigger-assets', '', '5'],
  ['agent-trigger-assets/viewer.js', 'export const viewer = 1\n', '0'],
  ['agent-trigger-main.mjs', 'export const gateway = 1\n', '0'],
]) {
  const tar = Buffer.concat([...entries.map(([n, b, t]) => ustarEntry(n, b, t)), Buffer.alloc(1024)])
  const gz = gzipSync(tar, { level: 9 })
  gz[4] = gz[5] = gz[6] = gz[7] = 0
  gz[9] = 3
  return gz
}
const names = ['chariox-kernel', 'chariox-managed-bootstrap', 'chariox-managed-bootstrap.service', 'chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker', 'libavcodec.so.61', 'libavutil.so.59', 'libva.so.2', 'libva-drm.so.2', 'libdrm.so.2', 'COPYING.LGPLv2.1', 'COPYING.VAAPI-MIT', 'FFMPEG-NOTICE.txt', 'com.chariox.calendar.chariox-app', 'com.chariox.calendar.publisher.json', 'com.chariox.mail.chariox-app', 'com.chariox.mail.publisher.json', 'chariox-agent-trigger-gateway.tar.gz', 'chariox-build-attestation', 'chariox-build-attestation-signature', 'chariox-builder-public-key', 'chariox-enrollment-observer', 'LICENSE', 'THIRD_PARTY_LICENSES.md']
const paths = ['/usr/local/bin/chariox-kernel', '/usr/local/bin/chariox-managed-bootstrap', '/etc/systemd/system/chariox-managed-bootstrap.service', '/usr/local/bin/chariox-app-package', '/usr/local/bin/chariox-app-wasm-worker', '/usr/local/bin/chariox-app-node-worker', '/usr/local/lib/chariox/display-codecs/libavcodec.so.61', '/usr/local/lib/chariox/display-codecs/libavutil.so.59', '/usr/local/lib/chariox/display-codecs/libva.so.2', '/usr/local/lib/chariox/display-codecs/libva-drm.so.2', '/usr/local/lib/chariox/display-codecs/libdrm.so.2', '/usr/local/lib/chariox/display-codecs/COPYING.LGPLv2.1', '/usr/local/lib/chariox/display-codecs/COPYING.VAAPI-MIT', '/usr/local/lib/chariox/display-codecs/FFMPEG-NOTICE.txt', '/usr/local/share/chariox/apps/com.chariox.calendar.chariox-app', '/usr/local/share/chariox/apps/com.chariox.calendar.publisher.json', '/usr/local/share/chariox/apps/com.chariox.mail.chariox-app', '/usr/local/share/chariox/apps/com.chariox.mail.publisher.json', '/usr/local/share/chariox/agent-trigger-gateway', '/usr/lib/chariox/build-attestation.json', '/usr/lib/chariox/build-attestation.sig', '/usr/lib/chariox/builder-public-key', '/usr/lib/chariox/enrollment-evidence.mjs', '/usr/local/share/doc/chariox/LICENSE', '/usr/local/share/doc/chariox/THIRD_PARTY_LICENSES.md']
const { privateKey, publicKey } = generateKeyPairSync('ed25519')
const key = publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64')
async function fixture(t, alter = () => {}) {
  const root = await mkdtemp(join(tmpdir(), 'boot-release-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  await mkdir(join(root, 'etc/chariox/boot'), { recursive: true })
  await writeFile(join(root, 'etc/chariox/boot/release-public-key'), key)
  const files = new Map(names.map((name, i) => [`artifacts/${name}`, name === 'chariox-agent-trigger-gateway.tar.gz' ? gatewayArchive() : Buffer.from(i === 2 ? '[Service]\nExecStart=/usr/local/bin/chariox-managed-bootstrap\n' : `test-${name}`)]))
  const manifest = Buffer.from(JSON.stringify({ schemaVersion: 2, sourceCommit: 'a'.repeat(40), sourceTree: 'b'.repeat(40), artifacts: names.map((name, i) => ({ name, path: paths[i], sha256: sha(files.get(`artifacts/${name}`)) })) }))
  files.set('release-manifest.json', manifest)
  files.set('release-manifest.sig', Buffer.from(sign(null, manifest, privateKey).toString('base64')))
  alter(files)
  let activated = 0
  const options = { root, url: 'https://releases.example/immutable/', digest: sha(manifest), fetcher: async url => { const bytes = files.get(url.pathname.replace('/immutable/', '')); return new Response(bytes, { status: bytes ? 200 : 404 }) }, activate: async () => { activated++ } }
  return { root, files, options, activated: () => activated }
}

test('authenticated release installs then activates only the common bootstrap unit', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  const f = await fixture(t)
  await installBootRelease(f.options)
  assert.equal(await readFile(join(f.root, 'usr/local/bin/chariox-kernel'), 'utf8'), 'test-chariox-kernel')
  assert.equal(f.activated(), 1)
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current'))).mode & 0o777, 0o755)
  await assert.rejects(installBootRelease(f.options), /already has a release/)
  assert.equal(f.activated(), 1)
})
test('the WASM worker installs read-only beside the kernel and a manifest without it is refused', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  const f = await fixture(t)
  await installBootRelease(f.options)
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/bin/chariox-app-package'))).mode & 0o777, 0o755)
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/bin/chariox-app-wasm-worker'))).mode & 0o777, 0o555)
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/bin/chariox-app-node-worker'))).mode & 0o777, 0o555)
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/bin/chariox-kernel'))).mode & 0o777, 0o755)
  for (const name of ['libavcodec.so.61', 'libavutil.so.59', 'libva.so.2', 'libva-drm.so.2', 'libdrm.so.2', 'COPYING.LGPLv2.1', 'COPYING.VAAPI-MIT', 'FFMPEG-NOTICE.txt']) {
    assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/lib/chariox/display-codecs', name))).mode & 0o777, 0o644)
  }
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/share/chariox/apps'))).mode & 0o777, 0o755)
  for (const name of ['com.chariox.calendar.chariox-app', 'com.chariox.calendar.publisher.json', 'com.chariox.mail.chariox-app', 'com.chariox.mail.publisher.json']) {
    assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/share/chariox/apps', name))).mode & 0o777, 0o644)
    assert.equal(await readFile(join(f.root, 'usr/local/share/chariox/apps', name), 'utf8'), `test-${name}`)
  }
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/share/chariox/agent-trigger-gateway'))).mode & 0o777, 0o755)
  assert.equal(await readFile(join(f.root, 'usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs'), 'utf8'), 'export const gateway = 1\n')
  assert.equal((await stat(join(f.root, 'usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs'))).mode & 0o777, 0o644)
  assert.equal(await readFile(join(f.root, 'usr/local/share/chariox/agent-trigger-gateway/agent-trigger-assets/viewer.js'), 'utf8'), 'export const viewer = 1\n')
  for (const omitted of ['chariox-app-wasm-worker', 'com.chariox.calendar.chariox-app', 'com.chariox.calendar.publisher.json', 'com.chariox.mail.chariox-app', 'com.chariox.mail.publisher.json', 'chariox-agent-trigger-gateway.tar.gz']) {
    const without = await fixture(t, files => {
      const manifest = JSON.parse(files.get('release-manifest.json'))
      manifest.artifacts = manifest.artifacts.filter(artifact => artifact.name !== omitted)
      const bytes = Buffer.from(JSON.stringify(manifest))
      files.set('release-manifest.json', bytes)
      files.set('release-manifest.sig', Buffer.from(sign(null, bytes, privateKey).toString('base64')))
    })
    await assert.rejects(installBootRelease({ ...without.options, digest: sha(without.files.get('release-manifest.json')) }), /unsupported boot release manifest/)
    assert.equal(without.activated(), 0)
  }
})
test('a signed release with another built-in App is refused', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  for (const instead of [undefined, 'com.chariox.calendar.chariox-app']) {
    const f = await fixture(t, files => {
      const manifest = JSON.parse(files.get('release-manifest.json'))
      manifest.artifacts = manifest.artifacts.filter(artifact => artifact.name !== instead)
      const name = 'com.chariox.camera.chariox-app'
      files.set(`artifacts/${name}`, Buffer.from('camera'))
      manifest.artifacts.push({ name, path: `/usr/local/share/chariox/apps/${name}`, sha256: sha(Buffer.from('camera')) })
      const bytes = Buffer.from(JSON.stringify(manifest))
      files.set('release-manifest.json', bytes)
      files.set('release-manifest.sig', Buffer.from(sign(null, bytes, privateKey).toString('base64')))
    })
    await assert.rejects(installBootRelease({ ...f.options, digest: sha(f.files.get('release-manifest.json')) }), /unsupported boot release manifest|invalid boot release artifact/)
    assert.equal(f.activated(), 0)
  }
})
test('a packaged release installs the licence and the notices of its own source commit', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  const root = await mkdtemp(join(tmpdir(), 'boot-package-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const put = async (path, text) => { await mkdir(dirname(join(root, path)), { recursive: true }); await writeFile(join(root, path), text); return join(root, path) }
  await put('image/etc/chariox/boot/release-public-key', key)
  await put('source/LICENSE', 'the licence of this commit\n')
  await put('source/THIRD_PARTY_LICENSES.md', 'the notices of this commit\n')
  for (const args of [['init', '-q'], ['add', '.'], ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', 'commit', '-qm', 'source']]) execFileSync('git', ['-C', join(root, 'source'), ...args])
  // The packager checks that every binary is a portable Linux ELF file.
  const elf = new Map([...['kernel', 'bootstrap', 'app-package', 'worker', 'node-worker', 'relay'].map(name => [name, 'executable']),
    ...['avcodec', 'avutil', 'libva', 'libva-drm', 'libdrm'].map(name => [name, 'codec'])])
  const inputs = []
  for (const name of ['kernel', 'bootstrap', 'enrollment-observer', 'bootstrap-unit', 'app-package', 'worker', 'node-worker', 'relay', 'avcodec', 'avutil', 'libva', 'libva-drm', 'libdrm', 'ffmpeg-license', 'vaapi-license', 'ffmpeg-notice'])
    inputs.push(`--${name}`, await put(`inputs/${name}`, elf.has(name) ? createMinimalLinuxElfFixture('linux-x64', elf.get(name), `test-${name}`) : `test-${name}\n`))
  for (const name of ['com.chariox.calendar.chariox-app', 'com.chariox.calendar.publisher.json', 'com.chariox.mail.chariox-app', 'com.chariox.mail.publisher.json']) await put(`apps/${name}`, name)
  await put('gateway/agent-trigger-main.mjs', 'export const entry = "boot"\n')
  await put('gateway/agent-trigger-assets/viewer.js', 'export const viewer = "boot"\n')
  const { digest } = JSON.parse(execFileSync(process.execPath, [fileURLToPath(new URL('../../scripts/package-runtime-release.mjs', import.meta.url)), ...inputs,
    '--builtin-apps-dir', join(root, 'apps'), '--agent-trigger-gateway', join(root, 'gateway'), '--signing-key', await put('signing-key.pem', privateKey.export({ type: 'pkcs8', format: 'pem' })),
    '--source', join(root, 'source'), '--output', join(root, 'release')], { encoding: 'utf8' }))
  const fetcher = async url => readFile(join(root, 'release', url.pathname.replace('/immutable/', ''))).then(bytes => new Response(bytes))
  await installBootRelease({ root: join(root, 'image'), url: 'https://releases.example/immutable/', digest, fetcher, activate: async () => {} })
  assert.equal(await readFile(join(root, 'image/usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs'), 'utf8'), 'export const entry = "boot"\n')
  assert.equal(await readFile(join(root, 'image/usr/local/share/chariox/agent-trigger-gateway/agent-trigger-assets/viewer.js'), 'utf8'), 'export const viewer = "boot"\n')
  assert.equal((await stat(join(root, 'image/usr/lib/chariox/current/usr/local/share/chariox/agent-trigger-gateway'))).mode & 0o777, 0o755)
  assert.equal((await stat(join(root, 'image/usr/lib/chariox/current/usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs'))).mode & 0o777, 0o644)
  for (const [name, text] of [['LICENSE', 'the licence of this commit\n'], ['THIRD_PARTY_LICENSES.md', 'the notices of this commit\n']]) {
    const path = join(root, 'image/usr/local/share/doc/chariox', name)
    assert.equal(await readFile(path, 'utf8'), text)
    assert.equal((await stat(path)).mode & 0o777, 0o644)
  }
})
for (const target of ['release-manifest.json', 'release-manifest.sig', 'artifacts/chariox-kernel', 'artifacts/chariox-managed-bootstrap.service', 'artifacts/com.chariox.calendar.chariox-app', 'artifacts/com.chariox.mail.chariox-app', 'artifacts/chariox-agent-trigger-gateway.tar.gz']) {
  test(`tampered ${target} cannot install or activate`, async t => {
    const { installBootRelease } = await import('./boot-release.mjs')
    const f = await fixture(t, files => files.set(target, Buffer.from('tampered')))
    await assert.rejects(installBootRelease(f.options))
    assert.equal(f.activated(), 0)
    await assert.rejects(readFile(join(f.root, 'usr/local/bin/chariox-kernel')))
  })
}
test('malformed, symlinked, escaping, or incomplete agent-trigger-gateway archive is refused before activation', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  const badArchives = [
    gatewayArchive([['agent-trigger-main.mjs', 'export {}\n', '0']]),
    gatewayArchive([['../escape.mjs', 'export {}\n', '0'], ['agent-trigger-main.mjs', 'export {}\n', '0'], ['agent-trigger-assets/viewer.js', 'export {}\n', '0']]),
    gatewayArchive([['agent-trigger-main.mjs', 'export {}\n', '2'], ['agent-trigger-assets/viewer.js', 'export {}\n', '0']]),
  ]
  for (const archive of badArchives) {
    const f = await fixture(t, files => {
      files.set('artifacts/chariox-agent-trigger-gateway.tar.gz', archive)
      const manifest = JSON.parse(files.get('release-manifest.json'))
      manifest.artifacts = manifest.artifacts.map(a => a.name === 'chariox-agent-trigger-gateway.tar.gz' ? { ...a, sha256: sha(archive) } : a)
      const bytes = Buffer.from(JSON.stringify(manifest))
      files.set('release-manifest.json', bytes)
      files.set('release-manifest.sig', Buffer.from(sign(null, bytes, privateKey).toString('base64')))
    })
    await assert.rejects(installBootRelease({ ...f.options, digest: sha(f.files.get('release-manifest.json')) }))
    assert.equal(f.activated(), 0)
  }
})
test('HTTP, credentials, fragments, mutable redirects and excessive bodies are refused', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  for (const url of ['http://releases.example/immutable/', 'https://user:pass@releases.example/', 'https://releases.example/#latest']) {
    const f = await fixture(t)
    await assert.rejects(installBootRelease({ ...f.options, url }))
  }
  const f = await fixture(t)
  await assert.rejects(installBootRelease({ ...f.options, fetcher: async () => new Response(null, { status: 302, headers: { location: 'https://other.example/latest' } }) }))
  await assert.rejects(installBootRelease({ ...f.options, fetcher: async () => new Response(Buffer.alloc(65537)) }))
  assert.equal(f.activated(), 0)
})
