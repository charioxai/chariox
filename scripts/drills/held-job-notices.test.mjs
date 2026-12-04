import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { observeHeldNoticeWhileWaiting, validateDrillFlags } from './held-job-notices.mjs'

const NOTICE = 'waiting to start for memory (about 2.5 GB needed, 1.0 GB free) on its kernel\n'
const DEADLINE = 'did not start before the deadline: it was last seen waiting for memory (about 2.5 GB needed, 1.0 GB free)\n'

function baseFlags(overrides = {}) {
  return new Map(Object.entries({
    '--kernel-binary': '/tmp/kernel',
    '--cli': '/tmp/cli.js',
    '--label': 'test',
    '--state-root': '/root/.chariox/dev/test-lane',
    '--evidence-dir': '/root/.chariox/dev/test-lane-evidence',
    ...overrides,
  }))
}

test('#1859-2 omitted or empty --evidence-dir fails clearly instead of resolving to CWD', () => {
  const omitted = baseFlags()
  omitted.delete('--evidence-dir')
  assert.throws(() => validateDrillFlags(omitted, '/repo/checkout'), /--evidence-dir/)

  const blank = baseFlags({ '--evidence-dir': '   ' })
  assert.throws(() => validateDrillFlags(blank, '/repo/checkout'), /--evidence-dir/)

  const inRepo = baseFlags({ '--evidence-dir': '/repo/checkout/sub' })
  assert.throws(() => validateDrillFlags(inRepo, '/repo/checkout'), /outside/)

  const valid = validateDrillFlags(baseFlags(), '/repo/checkout')
  assert.equal(valid.evidence, '/root/.chariox/dev/test-lane-evidence')
})

test('#1859-3 row 526 rejects hold notice that only appears after done and passes when seen while waiting', async () => {
  const readStepFor = dir => name => {
    const f = ext => { try { return readFileSync(join(dir, `${name}.${ext}`), 'utf8') } catch { return null } }
    return { code: Number(f('rc')), stdout: f('out'), stderr: f('err'), ms: Number(f('ms')) }
  }

  // Case A: notice and deadline written only when command exits (done already exists) -> MUST FAIL.
  const dirA = mkdtempSync(join(tmpdir(), 'held-notice-a-'))
  try {
    writeFileSync(join(dirA, 'held.rc'), '1')
    writeFileSync(join(dirA, 'held.ms'), '25000')
    writeFileSync(join(dirA, 'held.out'), '')
    writeFileSync(join(dirA, 'held.err'), NOTICE + DEADLINE)
    writeFileSync(join(dirA, 'done'), '')
    const resA = await observeHeldNoticeWhileWaiting({ holderDir: dirA, readStep: readStepFor(dirA), pollMs: 10, timeoutMs: 2000 })
    assert.equal(resA.sawNoticeWhileWaiting, false, 'notice written only at exit must not count as observed while waiting')
    assert.equal(resA.heldPass, false)
  } finally {
    rmSync(dirA, { recursive: true, force: true })
  }

  // Case B: notice appears on held.err while done does NOT exist yet, then deadline + done appear -> PASS.
  const dirB = mkdtempSync(join(tmpdir(), 'held-notice-b-'))
  try {
    writeFileSync(join(dirB, 'held.err'), '')
    const timer1 = setTimeout(() => {
      writeFileSync(join(dirB, 'held.err'), NOTICE)
    }, 30)
    const timer2 = setTimeout(() => {
      writeFileSync(join(dirB, 'held.err'), NOTICE + DEADLINE)
      writeFileSync(join(dirB, 'held.rc'), '1')
      writeFileSync(join(dirB, 'held.ms'), '25000')
      writeFileSync(join(dirB, 'held.out'), '')
      writeFileSync(join(dirB, 'done'), '')
    }, 90)
    try {
      const resB = await observeHeldNoticeWhileWaiting({ holderDir: dirB, readStep: readStepFor(dirB), pollMs: 10, timeoutMs: 2000 })
      assert.equal(resB.sawNoticeWhileWaiting, true)
      assert.equal(resB.heldPass, true)
    } finally {
      clearTimeout(timer1)
      clearTimeout(timer2)
    }
  } finally {
    rmSync(dirB, { recursive: true, force: true })
  }
})
