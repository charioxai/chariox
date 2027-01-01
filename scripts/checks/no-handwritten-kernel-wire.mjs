// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1018 / 2626: UI & Cloud tests read kernel wire data recorded from the pinned kernel
// (apps/kernel/tests/client-wire), never shapes typed by hand. Tests read them through
// recordedKernelReply().
import { excludedWebSources, excludedWorkspacePrefixes, installedSources, isCloudRepo, ossPrefix } from '../lib/ui-style-sources.mjs'
import { lineOf } from '../lib/rust-scan.mjs'
import { tsCode } from '../lib/ts-code.mjs'

export const WIRE = 'apps/kernel/tests/client-wire/'
const SCOPE = /\.(?:ts|tsx|mjs|js)$/
const TEST_OR_FIXTURE = /(?:\.test\.|\.spec\.|fixture|test-support|-regression\.|\/recorded-)/
const OSS_UI_PREFIXES = [
  'packages/ui-shell/',
  'packages/terminal-domain/',
  'packages/terminal-os-model/',
  'packages/kernel-transport/',
  'packages/kernel-client/',
  'packages/ui-web-platform/',
  'packages/control-plane-none/',
  'apps/ui/',
]

// The reply variants of the recorded files: `{"SessionState": {...}}` names SessionState.
function recordedVariants(ctx, wireDir) {
  const variants = new Set()
  const source = ctx.read(wireDir + 'manifest.json')
  const files = Object.keys(source ? JSON.parse(source).files ?? {} : {})
  if (!files.length) throw new Error('Missing kernel recording inventory at ' + wireDir + 'manifest.json. Run pnpm install.')
  for (const name of files) {
    if (!/^[a-z0-9-]+\.json$/.test(name)) throw new Error('Unexpected kernel recording name: ' + name)
    const file = wireDir + name
    const reply = ctx.read(file)
    if (!reply) throw new Error('Missing ' + file + '. Run pnpm install.')
    const keys = Object.keys(JSON.parse(reply))
    if (keys.length !== 1 || !/^[A-Za-z][A-Za-z0-9_]*$/.test(keys[0])) throw new Error(file + ' is not one kernel reply')
    variants.add(keys[0])
  }
  return [...variants].sort()
}

export default {
  name: 'no-handwritten-kernel-wire',
  ratchet: 'none',
  rule: 'row 1018/2626: tests read kernel replies recorded from the pinned kernel (apps/kernel/tests/client-wire), never a shape typed by hand',
  rootFix: 'read the reply with recordedKernelReply() (packages/terminal-domain/src/kernel-wire/recorded-kernel-wire.fixture.ts) and set only the values the test needs',
  scan(ctx) {
    const wireDir = ossPrefix(ctx) + 'apps/kernel/tests/client-wire/'
    const variants = recordedVariants(ctx, wireDir)
    // An object key naming a recorded reply and opening its payload: `{ SessionState: {` or `"SessionState": {`.
    const key = new RegExp(`(?<![\\w$.'"])(['"]?)(${variants.join('|')})\\1\\s*:\\s*\\{`, 'g')
    const findings = []
    const sources = new Map()
    if (isCloudRepo(ctx)) {
      const excludedWeb = excludedWebSources(ctx)
      const excludedPackages = excludedWorkspacePrefixes(ctx)
      const excluded = file => excludedWeb.has(file) || excludedPackages.some(prefix => file.startsWith(prefix))
      for (const file of ctx.files) {
        if (!excluded(file)) sources.set(file, file)
      }
      for (const [name, original] of [['terminal-domain', 'packages/terminal-domain/src/'], ['kernel-transport', 'apps/web/src/kernel/']]) {
        const dir = 'oss-ui/packages/' + name + '/'
        for (const p of installedSources(ctx, dir)) sources.set(p, original + p.slice(dir.length + 'src/'.length))
      }
    } else {
      for (const file of ctx.files) {
        if (OSS_UI_PREFIXES.some(prefix => file.startsWith(prefix))) sources.set(file, file)
      }
    }
    let scanned = 0
    for (const [p, file] of sources) {
      if (!SCOPE.test(file) || !TEST_OR_FIXTURE.test(file)) continue
      const text = ctx.read(p)
      if (text === null) continue
      scanned++
      const code = tsCode(text)
      for (const m of text.matchAll(key)) {
        // Code, not the text of a comment or a string: an unquoted key stays visible, a quoted one keeps its quote.
        if (code[m.index] !== text[m.index]) continue
        if (m[1] && code[m.index + 1] !== ' ') continue
        findings.push({ file, line: lineOf(text, m.index), what: `a ${m[2]} reply written by hand` })
      }
    }
    if (scanned === 0) {
      findings.push({ file: 'scripts/checks/no-handwritten-kernel-wire.mjs', line: 1, what: 'no-handwritten-kernel-wire scanned 0 test/fixture files (check scope/paths; a rule may never silently scan nothing)' })
    }
    return findings
  },
}
