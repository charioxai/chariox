// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'

import { installDrillSkill, listDrillSkills, removeDrillSkill } from './drill-skills.mjs'

/** A catalog that publishes only a change it reviewed, at the revision it was reviewed for. */
function catalogClient() {
  const state = { revision: 4, skills: [{ id: 'skill-0', name: 'older' }], reviewed: new Map(), sent: [] }
  const answers = {
    catalog: () => ({ kind: 'catalog', revision: state.revision, skills: state.skills.map((skill) => ({ skill })) }),
    preview: ({ mutation }) => {
      const id = `review-${state.reviewed.size + 1}`
      state.reviewed.set(id, JSON.stringify(mutation))
      return { kind: 'preview', review_receipt: { id } }
    },
    mutate: ({ mutation, review_receipt_id }) => {
      assert.equal(state.reviewed.get(review_receipt_id), JSON.stringify(mutation))
      assert.equal(mutation.expected_revision, state.revision)
      for (const action of mutation.actions) {
        if (action.action === 'install') state.skills.push({ id: `skill-${state.revision}`, name: action.source.path.split('/').at(-1) })
        else state.skills = state.skills.filter((skill) => skill.id !== action.skill_id)
      }
      state.revision += 1
      return { kind: 'published', revision: state.revision }
    },
  }
  return {
    state,
    async send({ SkillsV2: request }) {
      state.sent.push(request.action)
      return { SkillsV2: { result: answers[request.action](request) } }
    },
  }
}

test('a drill skill is reviewed, published and returned from the catalog', async () => {
  const client = catalogClient()
  const skill = await installDrillSkill(client, '/work/house-review')
  assert.deepEqual(skill, { id: 'skill-4', name: 'house-review' })
  assert.deepEqual(client.state.sent, ['catalog', 'preview', 'mutate', 'catalog'])
  assert.deepEqual((await listDrillSkills(client)).map((entry) => entry.name), ['older', 'house-review'])
})

test('removing a drill skill leaves the others and accepts one that is gone', async () => {
  const client = catalogClient()
  await installDrillSkill(client, '/work/house-review')
  await removeDrillSkill(client, 'house-review')
  await removeDrillSkill(client, 'house-review')
  assert.deepEqual((await listDrillSkills(client)).map((entry) => entry.name), ['older'])
})

test('an answer without a result stops the drill', async () => {
  await assert.rejects(installDrillSkill({ send: async () => ({ Error: { code: 'busy' } }) }, '/work/x'), /catalog gave no result.*busy/)
})
