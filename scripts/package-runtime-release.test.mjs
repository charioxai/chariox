import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { createHash, generateKeyPairSync } from 'node:crypto'
import { chmod, copyFile, mkdir, mkdtemp, readdir, readFile, rm, stat, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import test from 'node:test'
import { createMinimalLinuxElfFixture } from './lib/linux-elf-fixture.mjs'

const packager = fileURLToPath(new URL('./package-runtime-release.mjs', import.meta.url))
const signer = fileURLToPath(new URL('./sign-runtime-release.mjs', import.meta.url))

function runNode(args) {
  return spawnSync(process.execPath, args, { encoding: 'utf8' })
}

async function createFixture(root, arch = 'linux-x64') {
  const source = join(root, 'source')
  const inputs = join(root, 'inputs')
  const builtinApps = join(inputs, 'builtin-apps')
  await mkdir(source, { recursive: true })
  await mkdir(builtinApps, { recursive: true })
  await writeFile(join(source, 'README.md'), 'synthetic boot release source\n')
  await writeFile(join(source, 'LICENSE'), 'synthetic licence\n')
  await writeFile(join(source, 'THIRD_PARTY_LICENSES.md'), 'synthetic notices\n')
  const git = (args) => execFileSync('git', ['-C', source, ...args], { encoding: 'utf8' }).trim()
  git(['init'])
  git(['config', 'user.name', 'Test'])
  git(['config', 'user.email', 'test@example.invalid'])
  git(['add', 'README.md', 'LICENSE', 'THIRD_PARTY_LICENSES.md'])
  git(['commit', '-m', 'init'])

  // Ephemeral in-memory Ed25519 test key only; never an owner or release key.
  const { publicKey, privateKey } = generateKeyPairSync('ed25519')
  const privatePem = privateKey.export({ type: 'pkcs8', format: 'pem' })
  const publicBase64 = publicKey.export({ format: 'der', type: 'spki' }).subarray(-32).toString('base64')
  const signingKeyPath = join(root, 'ephemeral-release.pem')
  const trustedPublicKeyPath = join(root, 'trusted-release-public-key')
  await writeFile(signingKeyPath, privatePem, { mode: 0o600 })
  await writeFile(trustedPublicKeyPath, `${publicBase64}\n`, { mode: 0o644 })

  const artifactFiles = [
    ['kernel', 'chariox-kernel'],
    ['bootstrap', 'chariox-managed-bootstrap'],
    ['enrollment-observer', 'enrollment-evidence.mjs'],
    ['bootstrap-unit', 'chariox-managed-bootstrap.service'],
    ['app-package', 'chariox-app-package'],
    ['worker', 'chariox-app-wasm-worker'],
    ['node-worker', 'chariox-app-node-worker'],
    ['relay', 'chariox-relay'],
    ['avcodec', 'libavcodec.so.61'],
    ['avutil', 'libavutil.so.59'],
    ['libva', 'libva.so.2'],
    ['libva-drm', 'libva-drm.so.2'],
    ['libdrm', 'libdrm.so.2'],
    ['ffmpeg-license', 'COPYING.LGPLv2.1'],
    ['vaapi-license', 'COPYING.VAAPI-MIT'],
    ['ffmpeg-notice', 'FFMPEG-NOTICE.txt'],
    ['workflow-publication-gateway', 'workflow-publication-main.mjs'],
    ['agent-trigger-gateway', 'agent-trigger-main.mjs'],
  ]
  const elfKinds = new Map([
    ['kernel', 'executable'], ['bootstrap', 'executable'], ['app-package', 'executable'],
    ['worker', 'executable'], ['node-worker', 'executable'], ['relay', 'executable'],
    ['avcodec', 'codec'], ['avutil', 'codec'], ['libva', 'codec'], ['libva-drm', 'codec'], ['libdrm', 'codec'],
  ])
  const flags = []
  for (const [flag, name] of artifactFiles) {
    const filePath = join(inputs, name)
    const elfKind = elfKinds.get(flag)
    await writeFile(filePath, elfKind ? createMinimalLinuxElfFixture(arch, elfKind, `synthetic-${name}`) : `synthetic-${name}\n`)
    flags.push(`--${flag}`, filePath)
  }
  for (const app of ['calendar', 'mail']) {
    await writeFile(join(builtinApps, `com.chariox.${app}.chariox-app`), `synthetic-${app}-archive\n`)
    await writeFile(join(builtinApps, `com.chariox.${app}.publisher.json`), '{"id":"com.chariox"}\n')
  }
  flags.push('--builtin-apps-dir', builtinApps, '--source', source)

  return {
    source,
    builtinApps,
    signingKeyPath,
    trustedPublicKeyPath,
    publicBase64,
    sharedFlags: flags,
  }
}

async function directorySizeBytes(dir) {
  let total = 0
  for (const name of await readdir(dir)) {
    total += (await stat(join(dir, name))).size
  }
  return total
}

test('a boot release carries exactly Mail and Calendar: a missing, an unpaired and an extra App are refused', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'boot-release-apps-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const fx = await createFixture(root)
  const run = (name) => runNode([packager, ...fx.sharedFlags, '--signing-key', fx.signingKeyPath, '--output', join(root, name)])

  const complete = run('complete')
  assert.equal(complete.status, 0, complete.stderr)
  const manifest = JSON.parse(await readFile(join(root, 'complete/release-manifest.json')))
  const apps = manifest.artifacts.filter(({ path }) => path.startsWith('/usr/local/share/chariox/apps/'))
  assert.deepEqual(apps.map(({ name }) => name), [
    'com.chariox.calendar.chariox-app', 'com.chariox.calendar.publisher.json',
    'com.chariox.mail.chariox-app', 'com.chariox.mail.publisher.json',
  ])

  const refused = async (name, files, change) => {
    const kept = new Map(await Promise.all(files.map(async file => [file, await readFile(join(fx.builtinApps, file)).catch(() => null)])))
    await change()
    const result = run(name)
    assert.notEqual(result.status, 0, name)
    assert.match(result.stderr, /must be a flat directory containing exactly com\.chariox\.calendar\.chariox-app/, name)
    for (const [file, bytes] of kept) {
      if (bytes) await writeFile(join(fx.builtinApps, file), bytes)
      else await rm(join(fx.builtinApps, file))
    }
  }
  for (const app of ['calendar', 'mail']) {
    const files = [`com.chariox.${app}.chariox-app`, `com.chariox.${app}.publisher.json`]
    await refused(`without-${app}`, files, () => Promise.all(files.map(file => rm(join(fx.builtinApps, file)))))
    for (const file of files) await refused(`without-${file}`, [file], () => rm(join(fx.builtinApps, file)))
  }
  const camera = ['com.chariox.camera.chariox-app', 'com.chariox.camera.publisher.json']
  await refused('with-camera', camera, () => Promise.all(camera.map(file => writeFile(join(fx.builtinApps, file), 'camera\n'))))
})

test('nothing is signed while a file of the release list is missing or a file is not in the list', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'boot-release-list-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const fx = await createFixture(root)
  const listed = JSON.parse(await readFile(new URL('../deploy/runtime-release/release-files.json', import.meta.url), 'utf8'))
  // The real packager beside another list.
  const tools = join(root, 'tools')
  for (const file of ['scripts/package-runtime-release.mjs', 'scripts/lib/linux-elf-portability.mjs', 'deploy/runtime-release/release-files.mjs']) {
    await mkdir(join(tools, dirname(file)), { recursive: true })
    await copyFile(new URL(`../${file}`, import.meta.url), join(tools, file))
  }
  const pack = async (name, list, mode) => {
    await writeFile(join(tools, 'deploy/runtime-release/release-files.json'), JSON.stringify(list))
    const key = mode ? ['--trusted-release-public-key', fx.trustedPublicKeyPath] : ['--signing-key', fx.signingKeyPath]
    const result = runNode([join(tools, 'scripts/package-runtime-release.mjs'), ...(mode ? [mode] : []), ...fx.sharedFlags, ...key, '--output', join(root, name)])
    const signed = await stat(join(root, name, mode ? 'signing-request/request.json' : 'release-manifest.sig')).then(() => true, () => false)
    return { result, signed }
  }
  const unchanged = await pack('unchanged', listed)
  assert.equal(unchanged.result.status, 0, unchanged.result.stderr)
  assert.equal(unchanged.signed, true)
  const added = (fields) => [...listed, { name: 'new-file.txt', path: '/usr/local/share/chariox/new-file.txt', signed: [], recorded: [], ...fields }]
  for (const [name, list, message] of [
    ['signed', added({ signed: ['rented'] }), /release file missing: new-file\.txt/],
    ['recorded', added({ recorded: ['rented'] }), /release file missing: new-file\.txt/],
    ['dropped', listed.filter((file) => file.name !== 'libva.so.2'), /file is not in the release list: libva\.so\.2/],
  ]) {
    for (const mode of [undefined, 'prepare']) {
      const { result, signed } = await pack(`${name}-${mode}`, list, mode)
      assert.notEqual(result.status, 0, name)
      assert.match(result.stderr, message)
      assert.equal(signed, false)
    }
  }
})

test('row993 split boot release prepare -> offline KB sign -> assemble matches inline output byte-for-byte', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'boot-release-split-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const fx = await createFixture(root)

  const inlineOut = join(root, 'inline-out')
  const inlineRes = runNode([
    packager,
    ...fx.sharedFlags,
    '--signing-key', fx.signingKeyPath,
    '--output', inlineOut,
  ])
  assert.equal(inlineRes.status, 0, inlineRes.stderr)
  const inlineSummary = JSON.parse(inlineRes.stdout)

  const preparedOut = join(root, 'prepared-out')
  const prepareRes = runNode([
    packager,
    'prepare',
    ...fx.sharedFlags,
    '--trusted-release-public-key', fx.trustedPublicKeyPath,
    '--output', preparedOut,
  ])
  assert.equal(prepareRes.status, 0, prepareRes.stderr)
  const prepareSummary = JSON.parse(prepareRes.stdout)
  assert.equal(prepareSummary.mode, 'prepare')
  assert.match(prepareSummary.requestSha256, /^[0-9a-f]{64}$/)

  // Signing request directory carries ONLY KB-sized metadata documents, zero binaries.
  const reqFiles = (await readdir(prepareSummary.signingRequestDir)).sort()
  assert.deepEqual(reqFiles, ['build-attestation.json', 'release-manifest-template.json', 'request.json'])
  assert.ok(await directorySizeBytes(prepareSummary.signingRequestDir) < 16 * 1024, 'signing request must be KB-sized')

  const signedOut = join(root, 'signed-out')
  const signRes = runNode([
    signer,
    prepareSummary.signingRequestDir,
    prepareSummary.requestSha256,
    fx.signingKeyPath,
    signedOut,
  ])
  assert.equal(signRes.status, 0, signRes.stderr)
  const signSummary = JSON.parse(signRes.stdout)
  assert.equal(signSummary.manifestDigest, inlineSummary.digest)
  assert.deepEqual(
    (await readdir(signedOut)).sort(),
    ['chariox-build-attestation-signature', 'release-manifest.json', 'release-manifest.sig'],
  )
  assert.ok(await directorySizeBytes(signedOut) < 16 * 1024, 'signed reply must be KB-sized')

  const assembleRes = runNode([
    packager,
    'assemble',
    '--output', preparedOut,
    '--signed', signedOut,
    '--trusted-release-public-key', fx.trustedPublicKeyPath,
  ])
  assert.equal(assembleRes.status, 0, assembleRes.stderr)
  const assembleSummary = JSON.parse(assembleRes.stdout)
  assert.equal(assembleSummary.digest, inlineSummary.digest)

  // Output matches inline mode byte-for-byte, and signing-request scratch directory is removed.
  assert.deepEqual((await readdir(preparedOut)).sort(), (await readdir(inlineOut)).sort())
  assert.deepEqual((await readdir(join(preparedOut, 'artifacts'))).sort(), (await readdir(join(inlineOut, 'artifacts'))).sort())
  for (const name of ['release-manifest.json', 'release-manifest.sig']) {
    assert.deepEqual(await readFile(join(preparedOut, name)), await readFile(join(inlineOut, name)), name)
  }
  for (const name of await readdir(join(inlineOut, 'artifacts'))) {
    assert.deepEqual(
      await readFile(join(preparedOut, 'artifacts', name)),
      await readFile(join(inlineOut, 'artifacts', name)),
      `artifact ${name}`,
    )
  }
})

test('row993 boot external signer and assemble refuse wrong keys, loose perms, checksum mismatches, symlinks, and tampering', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'boot-release-split-neg-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const fx = await createFixture(root)

  // prepare refuses --signing-key.
  const badPrepare = runNode([
    packager,
    'prepare',
    ...fx.sharedFlags,
    '--signing-key', fx.signingKeyPath,
    '--trusted-release-public-key', fx.trustedPublicKeyPath,
    '--output', join(root, 'bad-prepare'),
  ])
  assert.notEqual(badPrepare.status, 0)

  const preparedOut = join(root, 'prepared')
  const prep = runNode([
    packager,
    'prepare',
    ...fx.sharedFlags,
    '--trusted-release-public-key', fx.trustedPublicKeyPath,
    '--output', preparedOut,
  ])
  assert.equal(prep.status, 0, prep.stderr)
  const { signingRequestDir, requestSha256 } = JSON.parse(prep.stdout)

  // Wrong request checksum rejected.
  assert.notEqual(
    runNode([signer, signingRequestDir, '0'.repeat(64), fx.signingKeyPath, join(root, 's-bad-sum')]).status,
    0,
  )

  // A request that lacks a file of the list, or was made with another list, is refused by name.
  const rewritten = async (label, change) => {
    const directory = join(root, label)
    await mkdir(directory)
    const parts = Object.fromEntries(await Promise.all(['request.json', 'build-attestation.json', 'release-manifest-template.json']
      .map(async name => [name, JSON.parse(await readFile(join(signingRequestDir, name), 'utf8'))])))
    change(parts['request.json'], parts['release-manifest-template.json'])
    const line = value => Buffer.from(JSON.stringify(value) + '\n')
    const sum = bytes => createHash('sha256').update(bytes).digest('hex')
    parts['request.json'].manifestTemplateSha256 = sum(line(parts['release-manifest-template.json']))
    for (const [name, value] of Object.entries(parts)) await writeFile(join(directory, name), line(value))
    return runNode([signer, directory, sum(line(parts['request.json'])), fx.signingKeyPath, join(root, `${label}-signed`)])
  }
  assert.equal((await rewritten('unchanged', () => {})).status, 0)
  const incomplete = await rewritten('incomplete', (request, template) => {
    template.artifacts = template.artifacts.filter(({ name }) => name !== 'agent-trigger-main.mjs')
  })
  assert.notEqual(incomplete.status, 0)
  assert.match(incomplete.stderr, /release file missing: agent-trigger-main\.mjs/)
  const otherList = await rewritten('other-list', request => { request.releaseFilesSha256 = '0'.repeat(64) })
  assert.notEqual(otherList.status, 0)
  assert.match(otherList.stderr, /release-files\.json of this signer is not the one of source commit [0-9a-f]{40}/)

  // Wrong Ed25519 signing key rejected.
  const other = generateKeyPairSync('ed25519')
  const otherKeyPath = join(root, 'other.pem')
  await writeFile(otherKeyPath, other.privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600 })
  assert.notEqual(
    runNode([signer, signingRequestDir, requestSha256, otherKeyPath, join(root, 's-wrong-key')]).status,
    0,
  )

  // Loose key permissions rejected.
  const looseKeyPath = join(root, 'loose.pem')
  await writeFile(looseKeyPath, await readFile(fx.signingKeyPath), { mode: 0o644 })
  await chmod(looseKeyPath, 0o644)
  assert.notEqual(
    runNode([signer, signingRequestDir, requestSha256, looseKeyPath, join(root, 's-loose-key')]).status,
    0,
  )

  // Symlink signing dir rejected.
  const symReq = join(root, 'sym-req')
  await symlink(signingRequestDir, symReq)
  assert.notEqual(
    runNode([signer, symReq, requestSha256, fx.signingKeyPath, join(root, 's-sym')]).status,
    0,
  )

  // Valid offline sign succeeds.
  const signedOut = join(root, 'signed-ok')
  const signOk = runNode([signer, signingRequestDir, requestSha256, fx.signingKeyPath, signedOut])
  assert.equal(signOk.status, 0, signOk.stderr)

  // Assemble refuses wrong trusted public key.
  const otherPubPath = join(root, 'other-pub')
  await writeFile(otherPubPath, `${other.publicKey.export({ format: 'der', type: 'spki' }).subarray(-32).toString('base64')}\n`)
  assert.notEqual(
    runNode([packager, 'assemble', '--output', preparedOut, '--signed', signedOut, '--trusted-release-public-key', otherPubPath]).status,
    0,
  )

  // Assemble refuses artifact tampered on disk after prepare.
  const kernelPath = join(preparedOut, 'artifacts', 'chariox-kernel')
  const origKernel = await readFile(kernelPath)
  await writeFile(kernelPath, 'tampered-kernel')
  assert.notEqual(
    runNode([packager, 'assemble', '--output', preparedOut, '--signed', signedOut, '--trusted-release-public-key', fx.trustedPublicKeyPath]).status,
    0,
  )
  await writeFile(kernelPath, origKernel)

  // Assemble succeeds once artifact matches signed manifest.
  const okAssemble = runNode([
    packager,
    'assemble',
    '--output', preparedOut,
    '--signed', signedOut,
    '--trusted-release-public-key', fx.trustedPublicKeyPath,
  ])
  assert.equal(okAssemble.status, 0, okAssemble.stderr)
  const manifestBytes = await readFile(join(preparedOut, 'release-manifest.json'))
  assert.equal(
    JSON.parse(okAssemble.stdout).digest,
    `sha256:${createHash('sha256').update(manifestBytes).digest('hex')}`,
  )
})

test('package-runtime-release defaults to x86_64-unknown-linux-gnu, supports aarch64-unknown-linux-gnu, and rejects unknown targets', async (t) => {
  const root = await mkdtemp(join(tmpdir(), 'chariox-package-release-target-'))
  t.after(() => rm(root, { recursive: true, force: true }))
  const fx = await createFixture(root)

  const outDefault = join(root, 'out-default')
  const defaultRes = runNode([packager, ...fx.sharedFlags, '--signing-key', fx.signingKeyPath, '--output', outDefault])
  assert.equal(defaultRes.status, 0, defaultRes.stderr)
  const defaultAtt = JSON.parse(await readFile(join(outDefault, 'artifacts', 'chariox-build-attestation'), 'utf8'))
  assert.equal(defaultAtt.target, 'x86_64-unknown-linux-gnu')

  const fxArm = await createFixture(join(root, 'arm64-fixture'), 'linux-arm64')
  const outArm = join(root, 'out-arm64')
  const armRes = runNode([packager, ...fxArm.sharedFlags, '--signing-key', fxArm.signingKeyPath, '--target', 'aarch64-unknown-linux-gnu', '--output', outArm])
  assert.equal(armRes.status, 0, armRes.stderr)
  const armAtt = JSON.parse(await readFile(join(outArm, 'artifacts', 'chariox-build-attestation'), 'utf8'))
  assert.equal(armAtt.target, 'aarch64-unknown-linux-gnu')

  const outBad = join(root, 'out-bad')
  const badRes = runNode([packager, ...fx.sharedFlags, '--signing-key', fx.signingKeyPath, '--target', 'arm-unknown-linux-gnueabi', '--output', outBad])
  assert.notEqual(badRes.status, 0)
  assert.match(badRes.stderr, /unsupported --target/)
})
