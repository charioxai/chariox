// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

import { readFileSync } from 'node:fs'
import { join } from 'node:path'

// Accept only reviewed expressions, including the chosen permissive branch.
const allowed = new Set([
  'MIT', 'MIT-0', 'Apache-2.0', 'ISC', 'BSD-2-Clause', 'BSD-3-Clause',
  'BlueOak-1.0.0', 'PSF-2.0', 'CC-BY-4.0', 'CC0-1.0', 'Unlicense', 'Zlib',
  '(MIT AND Zlib)', '(MIT OR EUPL-1.1+)', '(MPL-2.0 OR Apache-2.0)', 'MIT OR Apache-2.0',
])
const legacy = new Map([
  ['qrcode-terminal@0.12.0', 'Apache-2.0'],
  ['exif-parser@0.1.12', 'MIT'],
  ['khroma@2.1.0', 'MIT'],
])
const projects = JSON.parse(readFileSync(0, 'utf8'))
const workspace = new Set(projects.map(project => project.path))
const checked = new Set()

function check(entry, sdk) {
  const key = entry.path + ':' + sdk
  if (checked.has(key)) return
  checked.add(key)
  const pkg = JSON.parse(readFileSync(join(entry.path, 'package.json'), 'utf8'))
  const id = pkg.name + '@' + pkg.version
  if (pkg.name === 'elkjs') throw new Error('Remove elkjs from the UI dependency graph')
  const license = pkg.license ?? legacy.get(id)
  const agplCompatiblePlatformDep = !sdk && license === 'MPL-2.0'
  if (!allowed.has(license) && !agplCompatiblePlatformDep && !(workspace.has(entry.path) && !sdk && license === 'AGPL-3.0-only')) {
    throw new Error(`${id} needs licence review (${license ?? 'missing'})`)
  }
  for (const group of [entry.dependencies, entry.optionalDependencies, entry.devDependencies]) {
    for (const child of Object.values(group ?? {})) check(child, sdk)
  }
}

for (const project of projects) {
  const pkg = JSON.parse(readFileSync(join(project.path, 'package.json'), 'utf8'))
  check(project, pkg.license === 'MIT OR Apache-2.0')
}
if (checked.size <= workspace.size) throw new Error('Install the complete pnpm workspace before checking licences')
console.log(`Checked ${checked.size} package paths including SDK dependencies`)
