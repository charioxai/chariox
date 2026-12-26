// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// pnpm protocol:conformance: run client_protocol_conformance without leaving a
// fresh multi-gigabyte Cargo target directory inside every linked git worktree.
// Reuses CARGO_TARGET_DIR or CHARIOX_SHARED_CARGO_TARGET_DIR when set, else the
// primary checkout's shared target/ directory for linked worktrees, else cleans
// up an ephemeral target directory when --clean or bare-worktree mode applies.
import { spawn as spawnChild, spawnSync } from 'node:child_process'
import { existsSync, mkdtempSync, realpathSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { pathToFileURL } from 'node:url'

function safeRealpath(filePath) {
  try {
    return realpathSync(filePath)
  } catch {
    return path.resolve(filePath)
  }
}

function defaultRunGit(cwd, args) {
  const result = spawnSync('git', args, {
    cwd,
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  if (result.error || result.status !== 0) {
    return null
  }
  return result.stdout.trim()
}

export function parseConformanceArgs(argv = []) {
  let clean = false
  const cargoExtra = []
  const testExtra = []
  let afterSeparator = false

  for (const arg of argv) {
    if (!afterSeparator && arg === '--') {
      afterSeparator = true
      continue
    }
    if (!afterSeparator && arg === '--clean') {
      clean = true
      continue
    }
    if (afterSeparator) {
      testExtra.push(arg)
    } else {
      cargoExtra.push(arg)
    }
  }

  const testArgs = testExtra.includes('--nocapture') ? testExtra : ['--nocapture', ...testExtra]
  const cargoArgs = [
    'test',
    '--manifest-path',
    'apps/kernel/Cargo.toml',
    'client_protocol_conformance',
    ...cargoExtra,
    '--',
    ...testArgs,
  ]
  return { clean, cargoArgs }
}

export function resolveTargetDir({
  cwd = process.cwd(),
  env = process.env,
  clean = false,
  runGit = defaultRunGit,
  createTempDir = () => mkdtempSync(path.join(tmpdir(), 'chariox-protocol-conformance-target-')),
} = {}) {
  if (clean || env.CHARIOX_PROTOCOL_CONFORMANCE_CLEAN === '1') {
    return {
      targetDir: createTempDir(),
      cleanup: true,
      reason: 'ephemeral-clean',
    }
  }

  const explicit = env.CARGO_TARGET_DIR?.trim()
  if (explicit) {
    return {
      targetDir: explicit,
      cleanup: false,
      reason: 'cargo-target-dir-env',
    }
  }

  const shared = env.CHARIOX_SHARED_CARGO_TARGET_DIR?.trim()
  if (shared) {
    return {
      targetDir: shared,
      cleanup: false,
      reason: 'shared-target-env',
    }
  }

  const rawDirs = runGit(cwd, ['rev-parse', '--git-dir', '--git-common-dir'])
  if (rawDirs) {
    const lines = rawDirs.split(/\r?\n/).map(line => line.trim()).filter(Boolean)
    if (lines.length >= 2) {
      const gitDir = safeRealpath(path.resolve(cwd, lines[0]))
      const commonDir = safeRealpath(path.resolve(cwd, lines[1]))
      if (gitDir !== commonDir) {
        const commonRoot = path.dirname(commonDir)
        if (path.basename(commonDir) === '.git' && existsSync(path.join(commonRoot, 'Cargo.toml'))) {
          return {
            targetDir: path.join(commonRoot, 'target'),
            cleanup: false,
            reason: 'shared-worktree-primary',
          }
        }
        return {
          targetDir: createTempDir(),
          cleanup: true,
          reason: 'ephemeral-worktree',
        }
      }
    }
  }

  return {
    targetDir: null,
    cleanup: false,
    reason: 'primary-checkout',
  }
}

// Runs a child with inherited stdio and resolves with its exit status. SIGINT, SIGTERM and SIGHUP
// sent to this process are forwarded to the child, so the caller still gets to clean up after it.
// (spawnSync would block the event loop, and a signal would end this process before any cleanup.)
export function spawnForwardingSignals(command, args, options) {
  return new Promise(resolve => {
    const child = spawnChild(command, args, options)
    const forwarders = ['SIGINT', 'SIGTERM', 'SIGHUP'].map(signal => {
      const forward = () => { child.kill(signal) }
      process.on(signal, forward)
      return [signal, forward]
    })
    const finish = result => {
      for (const [signal, forward] of forwarders) {
        process.off(signal, forward)
      }
      resolve(result)
    }
    child.once('error', error => finish({ error }))
    child.once('close', (status, signal) => finish({ status, signal }))
  })
}

export async function runProtocolConformance({
  cwd = process.cwd(),
  env = process.env,
  argv = [],
  spawn = spawnForwardingSignals,
  runGit = defaultRunGit,
  createTempDir,
  removeDir = dir => rmSync(dir, { recursive: true, force: true }),
} = {}) {
  const { clean, cargoArgs } = parseConformanceArgs(argv)
  const resolved = resolveTargetDir({ cwd, env, clean, runGit, createTempDir })
  const childEnv = {
    ...env,
    CARGO_PROFILE_DEV_DEBUG: '0',
    CARGO_PROFILE_TEST_DEBUG: '0',
    CARGO_INCREMENTAL: '0',
  }
  if (resolved.targetDir) {
    childEnv.CARGO_TARGET_DIR = resolved.targetDir
  }

  let cleaned = false
  const cleanupOnce = () => {
    if (cleaned) return
    cleaned = true
    if (resolved.cleanup && resolved.targetDir) {
      removeDir(resolved.targetDir)
    }
  }
  if (resolved.cleanup && resolved.targetDir) {
    process.once('exit', cleanupOnce)
  }

  try {
    const result = await spawn('cargo', cargoArgs, {
      cwd,
      env: childEnv,
      stdio: 'inherit',
    })
    if (result.error) {
      console.error(`protocol:conformance failed to start cargo: ${result.error.message}`)
      return 1
    }
    if (result.signal) {
      console.error(`protocol:conformance cargo terminated by signal ${result.signal}`)
      return 1
    }
    return result.status ?? 1
  } finally {
    process.off('exit', cleanupOnce)
    cleanupOnce()
  }
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  process.exitCode = await runProtocolConformance({ argv: process.argv.slice(2) })
}
