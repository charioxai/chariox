// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Every kernel workspace crate (apps/kernel/src and apps/kernel/<crate>/src, including
// future crates such as apps/kernel/state/src) must be scanned by all six kernel lint gates.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'
import runtimeCardRegistry from './runtime-card-registry.mjs'
import noSpawnInPeriodicLoop from './no-spawn-in-periodic-loop.mjs'
import projectIdRequired from './project-id-required.mjs'
import noProviderNameList from './no-provider-name-list.mjs'
import { boundaryProblems } from '../oss-boundary-guard.mjs'

const REPO_ROOT = resolve(fileURLToPath(new URL('../..', import.meta.url)))
const BLOCKING_SCRIPT = join(REPO_ROOT, 'scripts/lint-kernel-blocking.mjs')

function workspaceKernelSrcRoots() {
  const cargoToml = readFileSync(join(REPO_ROOT, 'Cargo.toml'), 'utf8')
  const membersMatch = cargoToml.match(/members\s*=\s*\[([\s\S]*?)\]/)
  assert.ok(membersMatch, 'workspace Cargo.toml must list members')
  const roots = []
  for (const m of membersMatch[1].matchAll(/"(apps\/kernel(?:\/[^"]+)?)"/g)) {
    const dir = m[1]
    if (existsSync(join(REPO_ROOT, dir, 'src'))) {
      roots.push(`${dir}/src`)
    }
  }
  assert.ok(roots.includes('apps/kernel/src'), 'expected apps/kernel/src in workspace')
  assert.ok(roots.includes('apps/kernel/base/src'), 'expected apps/kernel/base/src in workspace')
  assert.ok(roots.includes('apps/kernel/device/src'), 'expected apps/kernel/device/src in workspace')
  assert.ok(roots.includes('apps/kernel/state/src'), 'expected apps/kernel/state/src in workspace')
  return roots
}

function makeMemoryCtx(filesMap) {
  const files = Object.keys(filesMap)
  return {
    root: null,
    files,
    read: p => (Object.prototype.hasOwnProperty.call(filesMap, p) ? filesMap[p] : null),
  }
}

const TARGET_ROOTS = [...new Set([...workspaceKernelSrcRoots(), 'apps/kernel/state/src'])]

test('runtime-card-registry scans every kernel crate including device and future subcrates', () => {
  for (const root of TARGET_ROOTS) {
    const probe = `${root}/probe_card.rs`
    const findings = runtimeCardRegistry.scan(makeMemoryCtx({
      'docs/runtime-card-types.json': '[]',
      'docs/card-decisions.json': '[]',
      [probe]: 'fn f() { let _ = LiveRoomInteraction::admitted(x); }\n',
    }))
    assert.ok(
      findings.some(f => f.file === probe),
      `runtime-card-registry missed ${probe}`,
    )
  }
})

test('no-spawn-in-periodic-loop scans every kernel crate including device and future subcrates', () => {
  for (const root of TARGET_ROOTS) {
    const probe = `${root}/probe_loop.rs`
    const findings = noSpawnInPeriodicLoop.scan(makeMemoryCtx({
      [probe]: 'fn tick() { loop { sleep(d); let _ = Command::new("ps"); } }\n',
    }))
    assert.ok(
      findings.some(f => f.file === probe),
      `no-spawn-in-periodic-loop missed ${probe}`,
    )
  }
})

test('project-id-required scans every kernel crate including device and future subcrates', () => {
  for (const root of TARGET_ROOTS) {
    const probe = `${root}/probe_project.rs`
    const findings = projectIdRequired.scan(makeMemoryCtx({
      [probe]: 'fn f(_id: Option<crate::session::ProjectId>) {}\n',
    }))
    assert.ok(
      findings.some(f => f.file === probe),
      `project-id-required missed ${probe}`,
    )
  }
})

test('no-provider-name-list scans every kernel crate including device and future subcrates', () => {
  for (const root of TARGET_ROOTS) {
    const probe = `${root}/probe_providers.rs`
    const findings = noProviderNameList.scan(makeMemoryCtx({
      [probe]: 'const PROVIDERS: &[&str] = &["claude", "codex", "opencode"];\n',
    }))
    assert.ok(
      findings.some(f => f.file === probe),
      `no-provider-name-list missed ${probe}`,
    )
  }
})

test('oss-boundary-guard scans control-plane paths in every kernel crate including device and future subcrates', () => {
  const dir = mkdtempSync(join(tmpdir(), 'chariox-oss-guard-crates-'))
  try {
    mkdirSync(join(dir, 'scripts'), { recursive: true })
    writeFileSync(join(dir, 'scripts/oss-boundary-guard.allow.json'), '[]\n')
    writeFileSync(join(dir, 'scripts/control-plane-paths.allow.json'), '[]\n')
    const files = ['scripts/oss-boundary-guard.allow.json', 'scripts/control-plane-paths.allow.json']
    for (const root of TARGET_ROOTS) {
      const full = join(dir, root)
      mkdirSync(full, { recursive: true })
      writeFileSync(join(full, 'probe_cp.rs'), 'const P: &str = "/v1/unlisted-probe-path";\n')
      files.push(`${root}/probe_cp.rs`)
    }
    const accepted = new Map([
      ['scripts/oss-boundary-guard.allow.json', new Set()],
      ['scripts/control-plane-paths.allow.json', new Set()],
    ])
    const problems = boundaryProblems(dir, files, accepted)
    for (const root of TARGET_ROOTS) {
      const probe = `${root}/probe_cp.rs`
      assert.ok(
        problems.some(p => p.file === probe),
        `oss-boundary-guard missed ${probe}`,
      )
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('lint-kernel-blocking scans every kernel crate including device and future subcrates', () => {
  const dir = mkdtempSync(join(tmpdir(), 'chariox-blocking-crates-'))
  try {
    for (const root of TARGET_ROOTS) {
      const full = join(dir, root)
      mkdirSync(full, { recursive: true })
      writeFileSync(join(full, 'probe_block.rs'), 'fn f() { let _g = env_lock::lock(); }\n')
    }
    const res = spawnSync(process.execPath, [BLOCKING_SCRIPT], { cwd: dir, encoding: 'utf8' })
    const output = `${res.stdout ?? ''}\n${res.stderr ?? ''}`
    assert.equal(res.status, 1, `expected blocking violations to fail: ${output}`)
    for (const root of TARGET_ROOTS) {
      const probe = `${root}/probe_block.rs`
      assert.ok(output.includes(probe), `lint-kernel-blocking missed ${probe}\n${output}`)
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
