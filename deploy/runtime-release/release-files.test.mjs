import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { releaseListProblem } from './boot-release.mjs'
import { changedList, recordedFiles, releaseFilesProblem, retiredFiles, signedFiles } from './release-files.mjs'

const cases = JSON.parse(await readFile(new URL('./release-list-cases.json', import.meta.url), 'utf8'))

for (const machine of ['rented', 'shared']) {
  test(`today's list of a ${machine} machine keeps the rule of the machines`, () => {
    assert.equal(releaseListProblem(changedList(machine, {}), { shared: machine === 'shared' }), undefined)
    // The record names only signed files, except the relay inside a folder and the Apps as one folder.
    const signed = signedFiles(machine)
    assert.deepEqual([...recordedFiles(machine).keys()].filter(name => !signed.has(name)), machine === 'rented' ? ['chariox-relay', 'chariox-builtin-apps'] : ['chariox-relay'])
  })
  test(`the rule answers every case of a ${machine} machine`, () => {
    for (const { title, change, refused, machines } of cases) {
      if (!machines.includes(machine)) continue
      const problem = releaseListProblem(changedList(machine, change), { shared: machine === 'shared' })
      if (refused) assert.ok(problem?.includes(refused), `${title}: ${problem}`)
      else assert.equal(problem, undefined, title)
    }
  })
}
test('both checkers that run alone carry the same rule', async () => {
  const rule = async file => (await readFile(new URL(file, import.meta.url), 'utf8')).match(/\/\/ Rule for the signed list: begin\.[^]*\/\/ Rule for the signed list: end\.\n/)?.[0].replace(/^\/\/.*\n/, '')
  const installer = await rule('./boot-release.mjs')
  assert.ok(installer)
  assert.equal(await rule('./verify-rootfs.mjs'), installer)
})
test('the order of a shared machine: what the builder records first, as every earlier release has it', () => {
  assert.deepEqual([...signedFiles('shared').keys()].slice(13, 20), [
    'FFMPEG-NOTICE.txt', 'workflow-publication-main.mjs', 'agent-trigger-main.mjs', 'chariox-builtin-apps',
    'chariox-enrollment-observer', 'chariox-managed-bootstrap.service', 'chariox-path1-managed-bootstrap.service',
  ])
})
test('who makes or signs a release hears the name of a missing and of a foreign file', () => {
  for (const machine of ['rented', 'shared']) {
    const listed = signedFiles(machine)
    const names = [...listed.keys()]
    assert.equal(releaseFilesProblem(listed, names), undefined)
    for (const name of names) assert.equal(releaseFilesProblem(listed, names.filter(other => other !== name)), `release file missing: ${name}`)
    assert.equal(releaseFilesProblem(listed, [...names, 'other']), 'file is not in the release list: other')
  }
})
test('a dropped file is named as retired in a further signed file, only for shared machines', () => {
  assert.deepEqual(retiredFiles('shared'), [])
  assert.equal(signedFiles('shared').has('retired-files.json'), false)
  const files = [
    { name: 'chariox-kernel', path: '/usr/local/bin/chariox-kernel', signed: ['rented', 'shared'], recorded: ['rented', 'shared'] },
    { name: 'chariox-old', path: '/usr/local/bin/chariox-old', signed: [], recorded: [], retired: ['shared'] },
  ]
  assert.deepEqual(retiredFiles('shared', files), ['chariox-old'])
  assert.deepEqual([...signedFiles('shared', files)], [['chariox-kernel', '/usr/local/bin/chariox-kernel'], ['retired-files.json', '/usr/lib/chariox/retired-files.json']])
  assert.deepEqual([...signedFiles('rented', files).keys()], ['chariox-kernel'])
})
