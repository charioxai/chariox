// SPDX-License-Identifier: AGPL-3.0-only
// Skills live in the kernel's catalog: a change is previewed first, and published with the receipt of
// that review. Plain requests and no imports, because the remote drill bundle carries this file alone.
const send = async (client, request) => {
  const response = await client.send({ SkillsV2: request })
  const result = response?.SkillsV2?.result
  if (!result) throw new Error(`Skills request ${request.action} gave no result: ${JSON.stringify(response).slice(0, 300)}`)
  return result
}

const publish = async (client, revision, action) => {
  const mutation = { scope: { kind: 'chariox' }, expected_revision: revision, actions: [action] }
  const preview = await send(client, { action: 'preview', mutation })
  await send(client, { action: 'mutate', mutation, review_receipt_id: preview.review_receipt.id })
}

/** The catalog's skills, each with at least `id` and `name`. */
export async function listDrillSkills(client) {
  return (await catalog(client)).skills
}

async function catalog(client) {
  const { revision, skills } = await send(client, { action: 'catalog', project_id: null, agent_id: null })
  return { revision, skills: skills.map((row) => row.skill) }
}

/** Installs the skill in `folder` for every agent of the kernel and returns its catalog record. */
export async function installDrillSkill(client, folder) {
  const before = await catalog(client)
  await publish(client, before.revision, {
    action: 'install',
    source: { kind: 'folder', path: folder },
    collision: { action: 'reject' },
    package_id: null,
  })
  const known = new Set(before.skills.map((skill) => skill.id))
  const added = (await listDrillSkills(client)).filter((skill) => !known.has(skill.id))
  if (added.length !== 1) throw new Error(`installing ${folder} added ${added.length} skills`)
  return added[0]
}

export async function removeDrillSkill(client, name) {
  const { revision, skills } = await catalog(client)
  const skill = skills.find((candidate) => candidate.name === name)
  if (skill) await publish(client, revision, { action: 'remove', skill_id: skill.id })
}
