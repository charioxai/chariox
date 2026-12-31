// The one list of what belongs in a Chariox release. The packagers build from it and refuse to sign when a file is missing.
// The machines do not know it: they install whatever files the signed release names, in the places Chariox may use.
// An import, not a read: the Setup program is packed into one file and must carry the list.
import list from './release-files.json' with { type: 'json' }

const machines = ['rented', 'shared']

function pick(field, machine) {
  if (!machines.includes(machine)) throw new Error(`unknown kind of machine: ${machine}`)
  return new Map(list.filter(file => file[field].includes(machine)).map(file => [file.name, file.path]))
}
/** Name and path of every file in the signed release of a `rented` or a `shared` machine. */
export const signedFiles = machine => pick('signed', machine)
/** Name and path of everything in the builder's record. */
export const recordedFiles = machine => pick('recorded', machine)
/** Applies one entry of release-list-cases.json to today's list. For the tests of every checker. */
export function changedList(machine, { add = [], remove = [], fillTo = 0 }, sum = name => `sha256:${Buffer.from(name).toString('hex').padEnd(64, '0').slice(0, 64)}`) {
  const artifacts = [...signedFiles(machine)].filter(([name]) => !remove.includes(name)).map(([name, path]) => ({ name, path }))
  artifacts.push(...add)
  for (let i = 0; artifacts.length < fillTo; i++) artifacts.push({ name: `fill-${i}`, path: `/usr/local/share/chariox/fill/${i}` })
  return artifacts.map(({ name, path, ...rest }) => ({ name, path, sha256: sum(name), ...rest }))
}
