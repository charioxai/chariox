// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'

const repoRoot = path.resolve(import.meta.dirname, '..')

async function withTempDir(fn) {
  const dir = mkdtempSync(path.join(tmpdir(), 'chariox-row454-'))
  try {
    return await fn(dir)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

function git(cwd, args) {
  return execFileSync('git', args, {
    cwd,
    encoding: 'utf8',
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: 'test',
      GIT_AUTHOR_EMAIL: 'test@example.com',
      GIT_COMMITTER_NAME: 'test',
      GIT_COMMITTER_EMAIL: 'test@example.com',
    },
  }).trim()
}

test('package.json routes protocol:conformance through the shared-target wrapper', () => {
  const pkg = JSON.parse(readFileSync(path.join(repoRoot, 'package.json'), 'utf8'))
  assert.equal(pkg.scripts['protocol:conformance'], 'node scripts/run-protocol-conformance.mjs')
})

test('linked git worktree reuses primary checkout target dir instead of creating a per-worktree target', async () => {
  const { resolveTargetDir, runProtocolConformance } = await import('./run-protocol-conformance.mjs')
  await withTempDir(async base => {
    const primary = path.join(base, 'primary')
    const worktree = path.join(base, 'wt-feature')
    mkdirSync(primary)
    writeFileSync(path.join(primary, 'Cargo.toml'), '[workspace]\n')
    git(primary, ['init', '-b', 'main'])
    git(primary, ['add', 'Cargo.toml'])
    git(primary, ['commit', '-m', 'init'])
    git(primary, ['worktree', 'add', '-b', 'feat', worktree])

    const resolved = resolveTargetDir({ cwd: worktree, env: {} })
    assert.equal(resolved.reason, 'shared-worktree-primary')
    assert.equal(resolved.cleanup, false)
    assert.equal(resolved.targetDir, path.join(realpathSync(primary), 'target'))

    let seenTargetDir = null
    let seenArgs = null
    const rc = await runProtocolConformance({
      cwd: worktree,
      env: {},
      argv: [],
      spawn(_cmd, args, opts) {
        seenArgs = args
        seenTargetDir = opts.env.CARGO_TARGET_DIR
        return { status: 0 }
      },
    })
    assert.equal(rc, 0)
    assert.equal(seenTargetDir, path.join(realpathSync(primary), 'target'))
    assert.deepEqual(seenArgs, [
      'test',
      '--manifest-path',
      'apps/kernel/Cargo.toml',
      'client_protocol_conformance',
      '--',
      '--nocapture',
    ])
    assert.equal(existsSync(path.join(worktree, 'target')), false)
  })
})

test('linked worktree off a bare repository uses an ephemeral target dir and cleans up on failure', async () => {
  const { runProtocolConformance } = await import('./run-protocol-conformance.mjs')
  await withTempDir(async base => {
    const seed = path.join(base, 'seed')
    const bare = path.join(base, 'repo.git')
    const worktree = path.join(base, 'wt-bare')
    mkdirSync(seed)
    writeFileSync(path.join(seed, 'Cargo.toml'), '[workspace]\n')
    git(seed, ['init', '-b', 'main'])
    git(seed, ['add', 'Cargo.toml'])
    git(seed, ['commit', '-m', 'init'])
    git(base, ['clone', '--bare', seed, bare])
    git(bare, ['worktree', 'add', '-b', 'feat', worktree, 'main'])

    let seenTargetDir = null
    const rc = await runProtocolConformance({
      cwd: worktree,
      env: {},
      argv: [],
      spawn(_cmd, _args, opts) {
        seenTargetDir = opts.env.CARGO_TARGET_DIR
        assert.ok(seenTargetDir && existsSync(seenTargetDir), 'ephemeral target dir must exist during cargo run')
        writeFileSync(path.join(seenTargetDir, 'artifact.bin'), 'bytes')
        return { status: 101 }
      },
    })
    assert.equal(rc, 101)
    assert.ok(seenTargetDir)
    assert.equal(existsSync(seenTargetDir), false, 'ephemeral target dir must be removed after failure')
  })
})

test('explicit CARGO_TARGET_DIR and CHARIOX_SHARED_CARGO_TARGET_DIR are respected without cleanup', async () => {
  const { resolveTargetDir } = await import('./run-protocol-conformance.mjs')
  const explicit = resolveTargetDir({
    cwd: repoRoot,
    env: { CARGO_TARGET_DIR: '/var/cache/chariox-target', CHARIOX_SHARED_CARGO_TARGET_DIR: '/other' },
  })
  assert.deepEqual(explicit, {
    targetDir: '/var/cache/chariox-target',
    cleanup: false,
    reason: 'cargo-target-dir-env',
  })

  const shared = resolveTargetDir({
    cwd: repoRoot,
    env: { CHARIOX_SHARED_CARGO_TARGET_DIR: '/var/cache/shared-target' },
  })
  assert.deepEqual(shared, {
    targetDir: '/var/cache/shared-target',
    cleanup: false,
    reason: 'shared-target-env',
  })
})

test('--clean and CHARIOX_PROTOCOL_CONFORMANCE_CLEAN=1 force an ephemeral target dir and strip --clean from cargo args', async () => {
  const { parseConformanceArgs, runProtocolConformance } = await import('./run-protocol-conformance.mjs')
  const parsed = parseConformanceArgs(['--clean', '--locked', '--', '--test-threads=1'])
  assert.equal(parsed.clean, true)
  assert.deepEqual(parsed.cargoArgs, [
    'test',
    '--manifest-path',
    'apps/kernel/Cargo.toml',
    'client_protocol_conformance',
    '--locked',
    '--',
    '--nocapture',
    '--test-threads=1',
  ])

  let createdDir = null
  const rc = await runProtocolConformance({
    cwd: repoRoot,
    env: { CARGO_TARGET_DIR: '/should/not/be/used' },
    argv: ['--clean'],
    spawn(_cmd, args, opts) {
      createdDir = opts.env.CARGO_TARGET_DIR
      assert.notEqual(createdDir, '/should/not/be/used')
      assert.equal(existsSync(createdDir), true)
      assert.equal(args.includes('--clean'), false)
      return { status: 0 }
    },
  })
  assert.equal(rc, 0)
  assert.ok(createdDir)
  assert.equal(existsSync(createdDir), false)

  let envCleanDir = null
  const rcEnv = await runProtocolConformance({
    cwd: repoRoot,
    env: { CHARIOX_PROTOCOL_CONFORMANCE_CLEAN: '1' },
    argv: [],
    spawn(_cmd, _args, opts) {
      envCleanDir = opts.env.CARGO_TARGET_DIR
      assert.equal(existsSync(envCleanDir), true)
      return { status: 0 }
    },
  })
  assert.equal(rcEnv, 0)
  assert.ok(envCleanDir)
  assert.equal(existsSync(envCleanDir), false)
})

test('does not duplicate --nocapture when caller passes it explicitly', async () => {
  const { parseConformanceArgs } = await import('./run-protocol-conformance.mjs')
  const parsed = parseConformanceArgs(['--', '--nocapture', '--exact'])
  assert.deepEqual(parsed.cargoArgs, [
    'test',
    '--manifest-path',
    'apps/kernel/Cargo.toml',
    'client_protocol_conformance',
    '--',
    '--nocapture',
    '--exact',
  ])
})

test('primary checkout keeps default Cargo target dir unless --clean is set', async () => {
  const { resolveTargetDir, runProtocolConformance } = await import('./run-protocol-conformance.mjs')
  await withTempDir(async base => {
    const primary = path.join(base, 'primary')
    mkdirSync(primary)
    writeFileSync(path.join(primary, 'Cargo.toml'), '[workspace]\n')
    git(primary, ['init', '-b', 'main'])
    git(primary, ['add', 'Cargo.toml'])
    git(primary, ['commit', '-m', 'init'])

    const resolved = resolveTargetDir({ cwd: primary, env: {} })
    assert.deepEqual(resolved, {
      targetDir: null,
      cleanup: false,
      reason: 'primary-checkout',
    })

    let createdDir = null
    const rc = await runProtocolConformance({
      cwd: primary,
      env: {},
      argv: ['--clean'],
      spawn(_cmd, _args, opts) {
        createdDir = opts.env.CARGO_TARGET_DIR
        assert.ok(createdDir && existsSync(createdDir))
        return { error: new Error('cargo missing') }
      },
    })
    assert.equal(rc, 1)
    assert.ok(createdDir)
    assert.equal(existsSync(createdDir), false, 'ephemeral dir must still be cleaned on spawn error')
  })
})

// Runs the real script with a stand-in `cargo` that writes into CARGO_TARGET_DIR and waits.
async function startRunnerWithFakeCargo(base, runnerArgs) {
  const bin = path.join(base, 'bin')
  const scratch = path.join(base, 'tmp')
  mkdirSync(bin)
  mkdirSync(scratch)
  const marker = path.join(base, 'cargo-signal')
  const fakeCargo = path.join(bin, 'cargo')
  writeFileSync(fakeCargo, `#!${process.execPath}
const fs = require('node:fs')
fs.writeFileSync(require('node:path').join(process.env.CARGO_TARGET_DIR, 'artifact.bin'), 'bytes')
fs.writeFileSync(${JSON.stringify(path.join(base, 'cargo-pid'))}, String(process.pid))
for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(sig, () => {
    fs.writeFileSync(${JSON.stringify(marker)}, sig)
    process.exit(130)
  })
}
setInterval(() => {}, 1000)
`)
  chmodSync(fakeCargo, 0o755)
  const runner = spawn(process.execPath, [path.join(repoRoot, 'scripts/run-protocol-conformance.mjs'), ...runnerArgs], {
    cwd: repoRoot,
    env: { ...process.env, PATH: `${bin}${path.delimiter}${process.env.PATH}`, TMPDIR: scratch, CARGO_TARGET_DIR: '', CHARIOX_SHARED_CARGO_TARGET_DIR: '' },
    stdio: ['ignore', 'ignore', 'pipe'],
  })
  let stderr = ''
  runner.stderr.on('data', chunk => { stderr += chunk })
  const exited = new Promise(resolve => runner.on('exit', (code, signal) => resolve({ code, signal })))
  const pidFile = path.join(base, 'cargo-pid')
  for (let i = 0; i < 200 && !existsSync(pidFile); i += 1) {
    await new Promise(resolve => setTimeout(resolve, 50))
  }
  assert.ok(existsSync(pidFile), `fake cargo never started: ${stderr}`)
  return { runner, exited, scratch, marker, cargoPid: Number(readFileSync(pidFile, 'utf8')), stderr: () => stderr }
}

for (const sig of ['SIGTERM', 'SIGINT', 'SIGHUP']) {
  test(`${sig} to the runner forwards to cargo and removes the ephemeral target dir`, { timeout: 30000 }, async () => {
    await withTempDir(async base => {
      const run = await startRunnerWithFakeCargo(base, ['--clean'])
      assert.equal(readdirSync(run.scratch).filter(name => name.startsWith('chariox-protocol-conformance-target-')).length, 1)
      try {
        run.runner.kill(sig)
        const { code } = await run.exited
        assert.equal(code, 130, run.stderr())
        assert.equal(existsSync(run.marker) && readFileSync(run.marker, 'utf8'), sig, 'cargo must receive the same signal')
        assert.deepEqual(readdirSync(run.scratch), [], 'ephemeral target dir must be removed after an interrupt')
      } finally {
        try { process.kill(run.cargoPid, 'SIGKILL') } catch { /* already gone */ }
      }
    })
  })
}

test('sets CARGO_PROFILE_DEV_DEBUG=0, CARGO_PROFILE_TEST_DEBUG=0 and CARGO_INCREMENTAL=0', async () => {
  const { runProtocolConformance } = await import('./run-protocol-conformance.mjs')
  await withTempDir(async base => {
    const existingTarget = path.join(base, 'shared-target')
    mkdirSync(existingTarget)
    let seenEnv = null
    const rc = await runProtocolConformance({
      cwd: repoRoot,
      env: {
        CARGO_TARGET_DIR: existingTarget,
        CARGO_PROFILE_DEV_DEBUG: '2',
        CARGO_PROFILE_TEST_DEBUG: 'full',
        CARGO_INCREMENTAL: '1',
      },
      argv: [],
      spawn(_cmd, _args, opts) {
        seenEnv = opts.env
        return { status: 0 }
      },
    })
    assert.equal(rc, 0)
    assert.equal(seenEnv.CARGO_TARGET_DIR, existingTarget)
    assert.equal(seenEnv.CARGO_PROFILE_DEV_DEBUG, '0')
    assert.equal(seenEnv.CARGO_PROFILE_TEST_DEBUG, '0')
    assert.equal(seenEnv.CARGO_INCREMENTAL, '0')
    assert.equal(existsSync(existingTarget), true, 'caller CARGO_TARGET_DIR must stay intact')
  })
})
