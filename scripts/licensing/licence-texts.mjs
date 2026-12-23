// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

import { readdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'

const licenceFile = /^(licen[cs]es?|copying|copyright|notice|unlicense|patents)([-._].*)?$/i
const code = /\.(rs|js|mjs|cjs|ts|go|py|json|html|c|h|toml)$/i
const skipped = new Set(['node_modules', 'tests', 'test', 'testdata', 'benches', 'examples', 'fuzz', 'target'])

/** The licence and notice texts a package publishes, including those of code it vendors. */
export function licenceTexts(directory) {
  const texts = []
  for (const entry of readdirSync(directory, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1))) {
    const path = join(directory, entry.name)
    if (entry.isDirectory()) {
      if (!skipped.has(entry.name.toLowerCase())) texts.push(...licenceTexts(path))
    } else if (entry.isFile() && licenceFile.test(entry.name) && !code.test(entry.name)) {
      const text = readFileSync(path, 'utf8').replaceAll('\r\n', '\n').replace(/[ \t]+$/gm, '').trim()
      if (text) texts.push(text)
    }
  }
  return texts
}

/** Name, version, licence, source and texts of an installed npm package. */
export function npmPackage(directory) {
  const metadata = JSON.parse(readFileSync(join(directory, 'package.json'), 'utf8'))
  const author = typeof metadata.author === 'string' ? metadata.author : metadata.author?.name
  return {
    name: metadata.name, version: metadata.version, licence: metadata.license?.type ?? metadata.license ?? 'see its text',
    authors: author ? [author] : [], source: `https://www.npmjs.com/package/${metadata.name}/v/${metadata.version}`,
    texts: licenceTexts(directory),
  }
}

/** Lists each package once, then every distinct licence text once. */
export function renderNotices(heading, sections, standardText) {
  const lines = [...heading, '']
  const texts = new Map()
  const standard = new Set()
  const number = text => {
    const key = text.replace(/\s+/g, ' ')
    if (!texts.has(key)) texts.set(key, { number: texts.size + 1, text })
    return texts.get(key).number
  }
  for (const [title, packages] of sections) {
    lines.push(title, '='.repeat(title.length), '')
    for (const entry of packages.sort((a, b) => (`${a.name} ${a.version}` < `${b.name} ${b.version}` ? -1 : 1))) {
      const line = `${entry.name} ${entry.version} · ${entry.licence} · ${entry.source}`
      if (entry.texts.length) lines.push(`${line} [${[...new Set(entry.texts.map(number))].join(', ')}]`)
      else {
        // The package names a licence but publishes no text: give the standard one.
        const names = ['MIT', 'Apache-2.0', 'LLVM-exception'].filter(name => entry.licence.includes(name))
        if (!names.length) throw new Error(`${entry.name} ${entry.version} (${entry.licence}) publishes no licence text; add it to scripts/licensing/native`)
        names.forEach(name => standard.add(name))
        const holders = entry.authors.map(author => author.replace(/\s*<[^>]*>/g, '').trim()).filter(Boolean)
        lines.push(`${line} · Copyright ${holders.join(', ') || `the ${entry.name} authors`} · standard text of ${names.join(' and ')} below`)
      }
    }
    lines.push('')
  }
  for (const { number, text } of texts.values()) lines.push('-'.repeat(72), `[${number}]`, '', text, '')
  for (const name of [...standard].sort()) lines.push('-'.repeat(72), `Standard text: ${name}`, '', standardText(name).trim(), '')
  return lines.join('\n')
}
