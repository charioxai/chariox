// The shrink-only behaviour every counted check shares, driven through the real runner with tracked-state as the example.
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'

const list = entries => `${JSON.stringify(entries)}\n`
const entry = (path, count = 1) => ({ path, count, why: 'before the check' })

function repo(extra = {}) {
  return makeRepo({ 'run/a.log': 'x', 'run/b.log': 'y', 'scripts/checks/tracked-state.allow.json': list([entry('run/a.log'), entry('run/b.log')]), ...extra })
}

test('a list that matches today passes', () => {
  const r = repo()
  assert.equal(r.run('tracked-state').status, 0)
  r.dispose()
})

test('a new violation outside the list is red and names the root fix', () => {
  const r = repo()
  r.write('run/c.log', 'z')
  const result = r.run('tracked-state')
  assert.equal(result.status, 1)
  assert.match(result.text, /run\/c\.log:0: tracked log, recording or database file\. Root fix: delete the file from the repository/)
  r.dispose()
})

test('an entry added to the list in this change is red', () => {
  const r = repo()
  r.write('run/c.log', 'z')
  r.write('scripts/checks/tracked-state.allow.json', list([entry('run/a.log'), entry('run/b.log'), entry('run/c.log')]))
  const result = r.run('tracked-state')
  assert.equal(result.status, 1)
  assert.match(result.text, /run\/c\.log is not in the list at the merge base/)
  r.dispose()
})

test('a raised count is red', () => {
  const r = repo()
  r.write('scripts/checks/tracked-state.allow.json', list([entry('run/a.log', 2), entry('run/b.log')]))
  const result = r.run('tracked-state')
  assert.equal(result.status, 1)
  assert.match(result.text, /run\/a\.log allows 2 but the merge base allows 1/)
  r.dispose()
})

test('a fixed file leaves a stale entry that --shrink deletes', () => {
  const r = repo()
  execFileSync('git', ['rm', '-q', 'run/a.log'], { cwd: r.root })
  const stale = r.run('tracked-state')
  assert.equal(stale.status, 1)
  assert.match(stale.text, /run\/a\.log:0: stale entry, the file no longer matches: delete it from scripts\/checks\/tracked-state\.allow\.json/)
  assert.equal(r.run('tracked-state', { args: ['--shrink'] }).status, 0)
  assert.equal(r.run('tracked-state').status, 0)
  r.dispose()
})

test('CI without a baseline fails instead of letting every entry pass', () => {
  const r = repo()
  assert.throws(() => execFileSync('node', [new URL('./run.mjs', import.meta.url).pathname, '--root', r.root], { env: { ...process.env, CI: 'true', CHARIOX_BOUNDARY_BASE: '' }, stdio: 'pipe' }), error => /CHARIOX_BOUNDARY_BASE/.test(String(error.stderr)))
  r.dispose()
})

test('the runner fetches missing origin/main and uses its merge base with the topic', t => {
  const upstream = repo()
  t.after(upstream.dispose)
  upstream.write('run/c.log', 'accepted upstream')
  upstream.write('scripts/checks/tracked-state.allow.json', list([entry('run/a.log'), entry('run/b.log'), entry('run/c.log')]))
  const merged = upstream.commit('main accepts a new entry')
  upstream.git('switch', '-c', 'topic')
  upstream.write('topic.txt', 'topic change')
  upstream.commit('topic change')
  upstream.git('switch', 'main')
  upstream.write('main.txt', 'main advances independently')
  const latest = upstream.commit('advance main')

  const clone = mkdtempSync(join(tmpdir(), 'rule-check-lint-base-'))
  t.after(() => rmSync(clone, { recursive: true, force: true }))
  const git = (...args) => execFileSync('git', args, { cwd: clone, encoding: 'utf8', stdio: 'pipe' }).trim()
  git('clone', '-q', '--single-branch', '--branch', 'topic', upstream.root, '.')
  git('branch', 'main', upstream.base)
  const run = (base = '') => {
    try {
      const text = execFileSync(process.execPath, [new URL('./run.mjs', import.meta.url).pathname, '--root', clone, '--only', 'tracked-state'], {
        env: { ...process.env, CI: 'true', CHARIOX_BOUNDARY_BASE: base },
        encoding: 'utf8',
        stdio: 'pipe',
      })
      return { status: 0, text }
    } catch (error) {
      return { status: error.status, text: error.stdout + error.stderr }
    }
  }

  assert.throws(() => git('rev-parse', '--verify', 'refs/remotes/origin/main'))
  const explicit = run(upstream.base)
  assert.equal(explicit.status, 1, explicit.text)
  assert.ok(explicit.text.includes(`lint:rules: baseline ${upstream.base} (CHARIOX_BOUNDARY_BASE)`))
  assert.match(explicit.text, /run\/c\.log is not in the list at the merge base/)
  assert.throws(() => git('rev-parse', '--verify', 'refs/remotes/origin/main'))

  const implicit = run()
  assert.equal(implicit.status, 0, implicit.text)
  assert.equal(git('rev-parse', 'refs/remotes/origin/main'), latest)
  assert.match(implicit.text, new RegExp(`lint:rules: baseline ${merged} \\(merge base with origin/main\\)`))
  assert.equal(git('rev-parse', 'refs/heads/main'), upstream.base)
  assert.match(run().text, new RegExp(`lint:rules: baseline ${merged}`))
})

test('a 1-to-1 directory move keeps its allowlist ceiling and cannot raise count, keep the old entry, or swap filenames', () => {
  const r = repo()
  r.write('moved/.keep', '')
  execFileSync('git', ['mv', 'run/a.log', 'moved/a.log'], { cwd: r.root })
  r.write('scripts/checks/tracked-state.allow.json', list([entry('moved/a.log'), entry('run/b.log')]))
  const renamed = r.run('tracked-state')
  assert.equal(renamed.status, 0, renamed.text)

  // Raising count across a move stays red
  r.write('scripts/checks/tracked-state.allow.json', list([entry('moved/a.log', 2), entry('run/b.log')]))
  const raised = r.run('tracked-state')
  assert.equal(raised.status, 1)
  assert.match(raised.text, /moved\/a\.log allows 2 but the merge base allows 1/)

  // Keeping the old path alongside the new path stays red
  r.write('scripts/checks/tracked-state.allow.json', list([entry('run/a.log'), entry('moved/a.log'), entry('run/b.log')]))
  const both = r.run('tracked-state')
  assert.equal(both.status, 1)
  assert.match(both.text, /run\/a\.log is not in the list at the merge base/)

  // Changing the file's basename (swap) stays red
  execFileSync('git', ['mv', 'moved/a.log', 'moved/other.log'], { cwd: r.root })
  r.write('scripts/checks/tracked-state.allow.json', list([entry('moved/other.log'), entry('run/b.log')]))
  const swap = r.run('tracked-state')
  assert.equal(swap.status, 1)
  assert.match(swap.text, /moved\/other\.log is not in the list at the merge base/)
  r.dispose()
})

test('copying an allowlisted file without deleting the old path is rejected as a new entry', () => {
  const r = repo()
  r.write('run/a-copy.log', 'x')
  r.write('scripts/checks/tracked-state.allow.json', list([entry('run/a.log'), entry('run/a-copy.log'), entry('run/b.log')]))
  const copied = r.run('tracked-state')
  assert.equal(copied.status, 1)
  assert.match(copied.text, /run\/a-copy\.log is not in the list at the merge base/)
  r.dispose()
})

test('unknown check name or empty --only fails instead of passing with zero checks', () => {
  const r = repo()
  try {
    const unknown = r.run('no-such-check')
    assert.equal(unknown.status, 1, unknown.text)
    assert.match(unknown.text, /unknown check\(s\) in --only: no-such-check/)
    assert.doesNotMatch(unknown.text, /lint:rules: ok/)

    const partial = r.run('tracked-state,missing-rule')
    assert.equal(partial.status, 1, partial.text)
    assert.match(partial.text, /unknown check\(s\) in --only: missing-rule/)
    assert.doesNotMatch(partial.text, /lint:rules: ok/)

    for (const extraArgs of [['--only', ''], ['--only', ' , '], ['--only']]) {
      let status = 0
      let text = ''
      try {
        text = execFileSync(process.execPath, [new URL('./run.mjs', import.meta.url).pathname, '--root', r.root, ...extraArgs], {
          encoding: 'utf8',
          stdio: 'pipe',
        })
      } catch (error) {
        status = error.status ?? 1
        text = String(error.stdout ?? '') + String(error.stderr ?? '')
      }
      assert.equal(status, 1, `expected failure for ${extraArgs.join(' ')}: ${text}`)
      assert.match(text, /--only requires at least one check name/)
      assert.doesNotMatch(text, /lint:rules: ok/)
    }
  } finally {
    r.dispose()
  }
})
