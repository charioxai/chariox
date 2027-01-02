import assert from 'node:assert/strict'
import { generateKeyPairSync, sign, createHash } from 'node:crypto'
import { mkdtemp, readFile, rm, mkdir, writeFile, stat, lstat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'
import { execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { createMinimalLinuxElfFixture } from '../../scripts/lib/linux-elf-fixture.mjs'
import { changedList, signedFiles } from './release-files.mjs'

const sha = bytes => `sha256:${createHash('sha256').update(bytes).digest('hex')}`
const files26 = signedFiles('rented')
const names = [...files26.keys()]
const { privateKey, publicKey } = generateKeyPairSync('ed25519')
const key = publicKey.export({ type: 'spki', format: 'der' }).subarray(-32).toString('base64')
async function fixture(t, alter = () => {}) {
  const root = await mkdtemp(join(tmpdir(), 'boot-release-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  await mkdir(join(root, 'etc/chariox/boot'), { recursive: true })
  await writeFile(join(root, 'etc/chariox/boot/release-public-key'), key)
  const files = new Map(names.map(name => [`artifacts/${name}`, Buffer.from(name === 'chariox-managed-bootstrap.service' ? '[Service]\nExecStart=/usr/local/bin/chariox-managed-bootstrap\n' : `test-${name}`)]))
  const manifest = Buffer.from(JSON.stringify({ schemaVersion: 2, sourceCommit: 'a'.repeat(40), sourceTree: 'b'.repeat(40), artifacts: names.map(name => ({ name, path: files26.get(name), sha256: sha(files.get(`artifacts/${name}`)) })) }))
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
test('the WASM worker installs read-only beside the kernel', async t => {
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
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/share/chariox/agent-trigger-gateway/workflow-publication-main.mjs'))).mode & 0o777, 0o644)
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs'))).mode & 0o777, 0o644)
  assert.equal(await readFile(join(f.root, 'usr/local/share/chariox/agent-trigger-gateway/agent-trigger-main.mjs'), 'utf8'), 'test-agent-trigger-main.mjs')
  assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/share/chariox/apps'))).mode & 0o777, 0o755)
  for (const name of ['com.chariox.calendar.chariox-app', 'com.chariox.calendar.publisher.json', 'com.chariox.mail.chariox-app', 'com.chariox.mail.publisher.json']) {
    assert.equal((await stat(join(f.root, 'usr/lib/chariox/current/usr/local/share/chariox/apps', name))).mode & 0o777, 0o644)
    assert.equal(await readFile(join(f.root, 'usr/local/share/chariox/apps', name), 'utf8'), `test-${name}`)
  }
})
const cases = JSON.parse(await readFile(new URL('./release-list-cases.json', import.meta.url), 'utf8')).filter(({ machines }) => machines.includes('rented'))
// The same release with another signed list; its files are served under their names.
async function changed(t, change) {
  let digest
  const f = await fixture(t, files => {
    const body = name => files.get(`artifacts/${name}`) ?? Buffer.from(`test-${name}`)
    const artifacts = changedList('rented', change, name => sha(body(name)))
    for (const { name } of artifacts) files.set(`artifacts/${name}`, body(name))
    const manifest = Buffer.from(JSON.stringify({ schemaVersion: 2, sourceCommit: 'a'.repeat(40), sourceTree: 'b'.repeat(40), artifacts }))
    files.set('release-manifest.json', manifest)
    files.set('release-manifest.sig', Buffer.from(sign(null, manifest, privateKey).toString('base64')))
    digest = sha(manifest)
  })
  const asked = []
  const fetcher = f.options.fetcher
  return { ...f, asked, options: { ...f.options, digest, fetcher: url => { asked.push(url.pathname); return fetcher(url) } } }
}
for (const { title, change, refused } of cases) {
  test(`signed list: ${title} is ${refused ? 'refused' : 'accepted'}`, async t => {
    const { installBootRelease } = await import('./boot-release.mjs')
    const f = await changed(t, change)
    if (!refused) {
      await installBootRelease(f.options)
      assert.equal(f.activated(), 1)
      for (const { name, path } of change.add ?? []) assert.equal(await readFile(join(f.root, path), 'utf8'), `test-${name}`)
      for (const name of change.remove ?? []) await assert.rejects(lstat(join(f.root, files26.get(name))), { code: 'ENOENT' })
      return
    }
    await assert.rejects(installBootRelease(f.options), error => {
      assert.ok(error.message.includes(refused), error.message)
      assert.equal(error.message.split('\n').length, 1)
      return true
    })
    assert.equal(f.activated(), 0)
    // Refused from the list alone: no file was asked for, none was written.
    assert.deepEqual(f.asked, ['/immutable/release-manifest.json', '/immutable/release-manifest.sig'])
    await assert.rejects(lstat(join(f.root, 'usr/lib/chariox/releases')), { code: 'ENOENT' })
  })
}
test('rights come from the place, not from the release', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  const add = [
    { name: 'chariox-new', path: '/usr/local/bin/chariox-new', mode: 0o755 },
    { name: 'chariox-app-new-worker', path: '/usr/local/bin/chariox-app-new-worker', mode: 0o555 },
    { name: 'libnew.so.1', path: '/usr/local/lib/chariox/new/libnew.so.1', mode: 0o644 },
  ]
  const f = await changed(t, { add: add.map(({ name, path }) => ({ name, path })) })
  await installBootRelease(f.options)
  for (const { path, mode } of add) assert.equal((await stat(join(f.root, path))).mode & 0o777, mode, path)
})
test('a full release installs: 128 files with the longest names', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  const f = await changed(t, { fillTo: 128 })
  await installBootRelease(f.options)
  assert.equal(f.asked.filter(path => path.startsWith('/immutable/artifacts/')).length, 128)
})
test('a release without built-in Apps installs', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  const f = await changed(t, { remove: names.filter(name => name.startsWith('com.chariox.')) })
  await installBootRelease(f.options)
  assert.equal(f.activated(), 1)
})
test('a file that the picture already has is never replaced', async t => {
  const { installBootRelease } = await import('./boot-release.mjs')
  const f = await changed(t, { add: [{ name: 'tool.py', path: '/usr/local/lib/chariox/tool.py' }] })
  await mkdir(join(f.root, 'usr/local/lib/chariox'), { recursive: true })
  await writeFile(join(f.root, 'usr/local/lib/chariox/tool.py'), 'from the picture')
  await assert.rejects(installBootRelease(f.options), /"tool\.py" refused: the picture already has \/usr\/local\/lib\/chariox\/tool\.py/)
  assert.equal(await readFile(join(f.root, 'usr/local/lib/chariox/tool.py'), 'utf8'), 'from the picture')
  assert.equal(f.activated(), 0)
})
test('the log says in one sentence which file was refused and why, and never the request', async t => {
  const { installBootRelease, failureLines } = await import('./boot-release.mjs')
  const fixed = 'authenticated boot install failed; do not enroll; inspect operator diagnostics and delete the failed allocation'
  const lines = async options => { try { await installBootRelease(options) } catch (error) { return failureLines(error) } assert.fail('must be refused') }
  const place = await changed(t, { add: [{ name: 'passwd', path: '/etc/passwd' }] })
  assert.deepEqual(await lines(place.options), ['release file "passwd" refused: its path /etc/passwd is outside the folders of Chariox', fixed])
  const wrongSum = await fixture(t, files => files.set('artifacts/libva.so.2', Buffer.from('tampered')))
  assert.deepEqual(await lines(wrongSum.options), ['release file "libva.so.2" refused: its content does not have the signed sha256', fixed])
  const absent = await fixture(t, files => files.delete('artifacts/libva.so.2'))
  assert.deepEqual(await lines(absent.options), ['release file "libva.so.2" not installed: the download failed with status 404', fixed])
  const wrongKey = await fixture(t, files => files.set('release-manifest.sig', Buffer.from(sign(null, files.get('release-manifest.json'), generateKeyPairSync('ed25519').privateKey).toString('base64'))))
  assert.deepEqual(await lines(wrongKey.options), ['release manifest signature mismatch', fixed])
  const broken = await fixture(t)
  const failing = async url => { if (url.pathname.endsWith('/libva.so.2')) throw new Error(`connect ${url.href}?token=secret`); return broken.options.fetcher(url) }
  assert.deepEqual(await lines({ ...broken.options, fetcher: failing }), ['release file "libva.so.2" not installed: the download failed', fixed])
  assert.deepEqual(await lines({ ...broken.options, fetcher: async () => { throw new Error('token=secret') } }), [fixed])
  const strange = await changed(t, { add: [{ name: 'a\u001b[2J\u202e\n' + 'x'.repeat(300), path: '/usr/local/share/chariox/x' }] })
  const [line] = await lines(strange.options)
  assert.match(line, /^release file "[ -~]{1,120}" refused: its name is not a plain file name$/)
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
  for (const name of ['kernel', 'bootstrap', 'enrollment-observer', 'bootstrap-unit', 'app-package', 'worker', 'node-worker', 'relay', 'avcodec', 'avutil', 'libva', 'libva-drm', 'libdrm', 'ffmpeg-license', 'vaapi-license', 'ffmpeg-notice', 'workflow-publication-gateway', 'agent-trigger-gateway'])
    inputs.push(`--${name}`, await put(`inputs/${name}`, elf.has(name) ? createMinimalLinuxElfFixture('linux-x64', elf.get(name), `test-${name}`) : `test-${name}\n`))
  for (const name of ['com.chariox.calendar.chariox-app', 'com.chariox.calendar.publisher.json', 'com.chariox.mail.chariox-app', 'com.chariox.mail.publisher.json']) await put(`apps/${name}`, name)
  const { digest } = JSON.parse(execFileSync(process.execPath, [fileURLToPath(new URL('../../scripts/package-runtime-release.mjs', import.meta.url)), ...inputs,
    '--builtin-apps-dir', join(root, 'apps'), '--signing-key', await put('signing-key.pem', privateKey.export({ type: 'pkcs8', format: 'pem' })),
    '--source', join(root, 'source'), '--output', join(root, 'release')], { encoding: 'utf8' }))
  const fetcher = async url => readFile(join(root, 'release', url.pathname.replace('/immutable/', ''))).then(bytes => new Response(bytes))
  await installBootRelease({ root: join(root, 'image'), url: 'https://releases.example/immutable/', digest, fetcher, activate: async () => {} })
  for (const [name, text] of [['LICENSE', 'the licence of this commit\n'], ['THIRD_PARTY_LICENSES.md', 'the notices of this commit\n']]) {
    const path = join(root, 'image/usr/local/share/doc/chariox', name)
    assert.equal(await readFile(path, 'utf8'), text)
    assert.equal((await stat(path)).mode & 0o777, 0o644)
  }
})
for (const target of ['release-manifest.json', 'release-manifest.sig', 'artifacts/chariox-kernel', 'artifacts/chariox-managed-bootstrap.service', 'artifacts/agent-trigger-main.mjs', 'artifacts/com.chariox.calendar.chariox-app', 'artifacts/com.chariox.mail.chariox-app']) {
  test(`tampered ${target} cannot install or activate`, async t => {
    const { installBootRelease } = await import('./boot-release.mjs')
    const f = await fixture(t, files => files.set(target, Buffer.from('tampered')))
    await assert.rejects(installBootRelease(f.options))
    assert.equal(f.activated(), 0)
    await assert.rejects(readFile(join(f.root, 'usr/local/bin/chariox-kernel')))
  })
}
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
