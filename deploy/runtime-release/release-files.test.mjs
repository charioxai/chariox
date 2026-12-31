import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { releaseListProblem } from './boot-release.mjs'
import { changedList, recordedFiles, signedFiles } from './release-files.mjs'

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
