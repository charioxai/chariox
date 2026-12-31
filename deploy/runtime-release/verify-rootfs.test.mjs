import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { createHash, generateKeyPairSync, sign } from 'node:crypto'
import { chmod, lstat, mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import { changedList, recordedFiles, signedFiles } from './release-files.mjs'

const verifyScript = fileURLToPath(new URL('./verify-rootfs.mjs', import.meta.url))
const sha = bytes => `sha256:${createHash('sha256').update(bytes).digest('hex')}`
const rawPublicKey = key => key.export({ format: 'der', type: 'spki' }).subarray(-32).toString('base64')

async function put(root, relPath, bytes, mode = 0o644) {
  const dest = join(root, relPath.replace(/^\//, ''))
  await mkdir(dirname(dest), { recursive: true })
  await writeFile(dest, bytes)
  await chmod(dest, mode)
}

async function shaTree(dir) {
  const meta = await lstat(dir)
  const hash = createHash('sha256')
  hash.update(`directory:1:.:${meta.mode & 0o7777}:`)
  async function walk(current, prefix = '') {
    const entries = (await readdir(current, { withFileTypes: true })).sort((a, b) => a.name < b.name ? -1 : a.name > b.name ? 1 : 0)
    for (const entry of entries) {
      const full = join(current, entry.name)
      const rel = prefix ? `${prefix}/${entry.name}` : entry.name
      const stat = await lstat(full)
      const mode = stat.mode & 0o7777
      if (entry.isDirectory()) {
        hash.update(`directory:${Buffer.byteLength(rel)}:${rel}:${mode}:`)
        await walk(full, rel)
      } else {
        hash.update(`file:${Buffer.byteLength(rel)}:${rel}:${mode}:${stat.size}:`)
        hash.update(await readFile(full))
      }
    }
  }
  await walk(dir)
  return `sha256:${hash.digest('hex')}`
}

const signed = signedFiles('shared')
const codecs = [...signed].filter(([, path]) => path.includes('/display-codecs/')).map(([name]) => name)
const relayPath = '/usr/lib/chariox/slice-build-context/apps/kernel/slice-linux-docker/prebuilt/chariox-relay'
const appsPath = '/usr/local/share/chariox/apps'

// A shared machine's release with every file of the one list, in the form the packagers give it.
async function makeRootfsFixture(t, {
  change = {}, // of the signed list, see release-list-cases.json
  record = entries => entries, // of the builder's record
  builtinAppsFiles = [
    ['com.chariox.mail.chariox-app', 'signed-mail-archive\n'],
    ['com.chariox.mail.publisher.json', '{"publisher_id":"com.chariox","key_id":"k1"}\n'],
  ],
  tamper = null, // a path whose content changes after signing
  rights = null, // [path, mode], set before signing
} = {}) {
  const base = await mkdtemp(join(tmpdir(), 'chariox-verify-rootfs-'))
  t.after(() => rm(base, { recursive: true, force: true }))
  const rootfs = join(base, 'rootfs')
  await mkdir(rootfs)
  const releaseKeys = generateKeyPairSync('ed25519')
  const builderKeys = generateKeyPairSync('ed25519')
  const releasePin = join(base, 'release.pub')
  const builderPin = join(base, 'builder.pub')
  await writeFile(releasePin, rawPublicKey(releaseKeys.publicKey))
  await writeFile(builderPin, rawPublicKey(builderKeys.publicKey))
  const source = { sourceCommit: 'a'.repeat(40), sourceTree: 'b'.repeat(40) }

  const has = name => !change.remove?.includes(name)
  await put(rootfs, relayPath, 'relay-bytes\n', 0o755)
  await put(rootfs, '/usr/lib/chariox/slice-image/layer.tar', 'layer\n')
  if (has('chariox-builtin-apps')) for (const [name, text] of builtinAppsFiles) await put(rootfs, `${appsPath}/${name}`, text)
  if (rights) await chmod(join(rootfs, rights[0]), rights[1])
  const sums = new Map([['chariox-relay', sha('relay-bytes\n')]])
  const folders = ['chariox-builtin-apps', 'chariox-slice-image', 'chariox-slice-build-context'].filter(has)
  for (const name of folders) sums.set(name, await shaTree(join(rootfs, signed.get(name))))
  const own = ['chariox-build-attestation', 'chariox-build-attestation-signature', 'chariox-builder-public-key']
  const files = [...signed, ...(change.add ?? []).map(({ name, path }) => [name, path])]
    .filter(([name]) => has(name) && !folders.includes(name) && !own.includes(name))
  for (const [name, path] of files) {
    sums.set(name, sha(`test-${name}\n`))
    // A path that the rule refuses is never read; only a good one needs its file.
    if (/^\/(usr|etc\/systemd)\/[!-~]+[^/]$/.test(path) && !path.includes('/.') && !path.includes('//')) await put(rootfs, path, `test-${name}\n`).catch(() => {})
  }
  const entries = [...recordedFiles('shared').keys()].filter(name => sums.has(name)).map(name => ({ name, sha256: sums.get(name) }))
  const attestation = Buffer.from(JSON.stringify({ schemaVersion: 1, ...source, target: 'x86_64-unknown-linux-gnu', artifacts: record(entries) }))
  for (const [i, bytes] of [attestation, sign(null, attestation, builderKeys.privateKey).toString('base64'), rawPublicKey(builderKeys.publicKey)].entries()) {
    await put(rootfs, signed.get(own[i]), bytes)
    sums.set(own[i], sha(bytes))
  }
  if (tamper) await put(rootfs, tamper, 'tampered\n')
  const manifest = Buffer.from(JSON.stringify({ schemaVersion: 2, ...source, artifacts: changedList('shared', change, name => sums.get(name) ?? sha('')) }))
  await put(rootfs, '/usr/lib/chariox/release-manifest.json', manifest)
  await put(rootfs, '/usr/lib/chariox/release-manifest.sig', sign(null, manifest, releaseKeys.privateKey).toString('base64'))
  await put(rootfs, '/usr/lib/chariox/release-public-key', rawPublicKey(releaseKeys.publicKey))
  return () => spawnSync(process.execPath, [verifyScript, rootfs, sha(manifest), releasePin, builderPin], { encoding: 'utf8' })
}
const recorded = name => entries => [...entries, { name, sha256: sha(`test-${name}\n`) }]
const unrecorded = name => entries => entries.filter(entry => entry.name !== name)
const otherSum = name => entries => entries.map(entry => entry.name === name ? { name, sha256: `sha256:${'f'.repeat(64)}` } : entry)
async function refused(t, options, message) {
  const result = (await makeRootfsFixture(t, options))()
  assert.notEqual(result.status, 0, String(message))
  assert.match(result.stderr, message)
}
async function accepted(t, options) {
  const result = (await makeRootfsFixture(t, options))()
  assert.equal(result.status, 0, result.stderr)
}

test('verify-rootfs accepts a release with every file of the one list, in any order of the record', async t => {
  await accepted(t, {})
  await accepted(t, { record: entries => entries.toReversed() })
})

test('verify-rootfs accepts a new file and the absence of a former one', async t => {
  await accepted(t, { change: { add: [{ name: 'notes.txt', path: '/usr/lib/chariox/notes.txt' }] } })
  for (const name of [...codecs, 'chariox', 'agent-trigger-main.mjs', 'workflow-publication-main.mjs', 'chariox-builtin-apps', 'chariox-slice-broker.service']) {
    await accepted(t, { change: { remove: [name] } })
  }
  const program = { add: [{ name: 'chariox-new', path: '/usr/local/bin/chariox-new' }] }
  await accepted(t, { change: program, record: recorded('chariox-new') })
  await refused(t, { change: program }, /do not match the signed release: "chariox-new" is missing in it/)
})

test("verify-rootfs holds the builder's record against the signed list by name and sum", async t => {
  for (const name of recordedFiles('shared').keys()) {
    await refused(t, { record: unrecorded(name) }, new RegExp(`builder attestation artifacts do not match the signed release: "${name.replaceAll('.', '\\.')}" is missing in it`))
    await refused(t, { record: otherSum(name) }, new RegExp(`builder attestation artifacts do not match the signed release: "${name.replaceAll('.', '\\.')}" has another sha256`))
  }
  await refused(t, { change: { remove: ['libva.so.2'] }, record: recorded('libva.so.2') }, /"libva\.so\.2" is not in the signed release/)
  await refused(t, { record: entries => [...entries, entries[0]] }, /"chariox-kernel" is in it twice/)
})

test('verify-rootfs refuses a file that changed after signing or is missing on the disk', async t => {
  for (const name of ['FFMPEG-NOTICE.txt', 'agent-trigger-main.mjs', 'chariox']) {
    await refused(t, { tamper: signed.get(name) }, new RegExp(`release artifact ${name.replaceAll('.', '\\.')} is corrupted`))
  }
  await refused(t, { tamper: `${appsPath}/com.chariox.mail.chariox-app` }, /release artifact chariox-builtin-apps is corrupted/)
  await refused(t, { tamper: '/usr/local/share/chariox/undeclared' }, /undeclared entry: usr\/local\/share\/chariox\/undeclared/)
})

test('verify-rootfs requires the built-in Apps to be flat pairs', async t => {
  const mail = [['com.chariox.mail.chariox-app', 'signed-mail-archive\n'], ['com.chariox.mail.publisher.json', '{}\n']]
  await refused(t, { builtinAppsFiles: [...mail, ['stray.txt', 'unexpected\n']] }, /unsupported file: stray\.txt/)
  await refused(t, { builtinAppsFiles: [...mail, ['sub/extra.chariox-app', 'nested\n']] }, /flat/)
  await refused(t, { builtinAppsFiles: mail.slice(0, 1) }, /missing com\.chariox\.mail\.publisher\.json/)
  await refused(t, { builtinAppsFiles: mail.slice(1) }, /stray com\.chariox\.mail\.publisher\.json/)
})

test('verify-rootfs takes the built-in Apps only with the rights 0755 and 0644, and nothing with setuid, setgid or sticky', async t => {
  const mail = `${appsPath}/com.chariox.mail.chariox-app`
  for (const mode of [0o600, 0o755, 0o666]) await refused(t, { rights: [mail, mode] }, /other rights than 0644: com\.chariox\.mail\.chariox-app/)
  await refused(t, { rights: [appsPath, 0o700] }, /other rights than 0755/)
  for (const mode of [0o4755, 0o2755, 0o1755]) await refused(t, { rights: [relayPath, mode] }, /setuid, setgid or sticky/)
  await refused(t, { rights: ['/usr/lib/chariox/slice-image', 0o2755] }, /setuid, setgid or sticky/)
})

test('verify-rootfs accepts a full release: 128 files with the longest names, all in the record', async t => {
  const add = changedList('shared', { fillTo: 128 }).slice(signed.size).map(({ name, path }) => ({ name, path }))
  assert.equal(signed.size + add.length, 128)
  await accepted(t, { change: { add }, record: entries => {
    const all = add.reduce((list, { name }) => recorded(name)(list), entries)
    assert.ok(JSON.stringify(all).length > 16 * 1024)
    return all
  } })
})

const cases = JSON.parse(await readFile(new URL('./release-list-cases.json', import.meta.url), 'utf8'))
test('verify-rootfs refuses every list that the rule refuses, with the same sentence', async t => {
  for (const { title, change, refused: why, machines } of cases) {
    if (!why || !machines.includes('shared')) continue
    const result = (await makeRootfsFixture(t, { change }))()
    assert.notEqual(result.status, 0, title)
    assert.ok(result.stderr.includes(why), `${title}: ${result.stderr}`)
  }
})

test('verify-rootfs checks the full managed order with both gateways and the CLI', async t => {
  const managedBinaries = ['chariox-app-package', 'chariox-app-wasm-worker', 'chariox-app-node-worker', 'chariox']
  const full = { managedBinaries, includeWorkflowGateway: true }
  const attested = (await makeRootfsFixture(t, full))()
  assert.equal(attested.status, 0, attested.stderr)
  const mismatch = (await makeRootfsFixture(t, { ...full, corruptAttestationDigestFor: 'workflow-publication-main.mjs' }))()
  assert.notEqual(mismatch.status, 0)
  assert.match(mismatch.stderr, /builder attestation artifacts do not match/)
})
