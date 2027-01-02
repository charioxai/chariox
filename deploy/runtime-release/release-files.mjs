// The one list of what belongs in a Chariox release. The packagers build from it and refuse to sign when a file is missing.
// The machines do not know it: they install whatever files the signed release names, in the places Chariox may use.
// An import, not a read: the Setup program is packed into one file and must carry the list.
import list from './release-files.json' with { type: 'json' }

const machines = ['rented', 'shared']

function pick(field, machine, files = list) {
  if (!machines.includes(machine)) throw new Error(`unknown kind of machine: ${machine}`)
  return new Map(files.filter(file => file[field].includes(machine)).map(file => [file.name, file.path]))
}
/** Names of files that former releases had and that this one drops on purpose: entries with `"retired": ["shared"]`. */
export const retiredFiles = (machine, files = list) => files.filter(file => file.retired?.includes(machine)).map(file => file.name)
export const retiredFilesName = 'retired-files.json'
/** Name and path of every file in the signed release of a `rented` or a `shared` machine. */
export function signedFiles(machine, files = list) {
  const signed = [...pick('signed', machine, files)]
  if (machine === 'rented') return new Map(signed)
  // The former capture script knows this order: what the builder records comes first.
  const recorded = pick('recorded', machine, files)
  const ordered = [...signed.filter(([name]) => recorded.has(name)), ...signed.filter(([name]) => !recorded.has(name))]
  // Only an update needs these names, and only a shared machine is updated in place.
  if (retiredFiles(machine, files).length) ordered.push([retiredFilesName, `/usr/lib/chariox/${retiredFilesName}`])
  return new Map(ordered)
}
/** Names the first file that is missing or does not belong into the release. For everyone who makes or signs one. */
export function releaseFilesProblem(listed, names) {
  const present = new Set(names)
  for (const name of listed.keys()) if (!present.has(name)) return `release file missing: ${name}`
  for (const name of present) if (!listed.has(name)) return `file is not in the release list: ${name}`
}
/** Name and path of everything in the builder's record. */
export const recordedFiles = machine => pick('recorded', machine)
/** Applies one entry of release-list-cases.json to today's list. For the tests of every checker. */
export function changedList(machine, { add = [], remove = [], fillTo = 0 }, sum = name => `sha256:${Buffer.from(name).toString('hex').padEnd(64, '0').slice(0, 64)}`) {
  const artifacts = [...signedFiles(machine)].filter(([name]) => !remove.includes(name)).map(([name, path]) => ({ name, path }))
  artifacts.push(...add)
  // The longest names there may be, so that a full list is also the largest one.
  for (let i = 0; artifacts.length < fillTo; i++) artifacts.push({ name: `fill-${i}-`.padEnd(128, 'x'), path: `/usr/local/share/chariox/fill/${i}` })
  return artifacts.map(({ name, path, ...rest }) => ({ name, path, sha256: sum(name), ...rest }))
}
