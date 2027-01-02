// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'
import check from './ui-type-scale.mjs'

const registry = [
  'export const structure = {',
  '  "prose-body": "14px",',
  '  "display-lg": "24px",',
  '} as const',
  'export const phoneTypeScale = {',
  '  body: "14px",',
  '  caption: "12px",',
  '  target: "44px",',
  '} as const',
].join('\n')

test('approved type-scale tokens pass in OSS packages/ui-shell', () => {
  const r = makeRepo({
    'packages/terminal-os-model/src/tokens/registry.ts': registry,
    'packages/ui-shell/src/terminal-os/panel-styles.ts': [
      'export const s = `',
      '  .a { font-size: var(--ui-text); }',
      '  .b { font-size: var(--ap-small); }',
      '  .c { font-size: ${phoneTypeScale.body}; }',
      '`',
    ].join('\n'),
  })
  try {
    assert.equal(r.run(check.name).status, 0)
  } finally {
    r.dispose()
  }
})

test('rejects raw px font-size, forbidden sub-12px token, --ap-* outside terminal-os, and static inline fontSize', () => {
  const r = makeRepo({
    'packages/terminal-os-model/src/tokens/registry.ts': registry,
    'packages/ui-shell/src/design-system/bad-styles.ts': [
      'export const s = `',
      '  .a { font-size: 11px; }',
      '  .b { font-size: var(--ap-chrome); }',
      '  .c { font-size: var(--ap-text); }',
      '`',
      'export const x = <div style={{ fontSize: 13 }} />',
    ].join('\n'),
  })
  try {
    const res = r.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /font-size: 11px/)
    assert.match(res.text, /forbidden sub-12px token var\(--ap-chrome\)/)
    assert.match(res.text, /cannot be used outside terminal-os/)
    assert.match(res.text, /inline fontSize: 13/)
  } finally {
    r.dispose()
  }
})

test('refuses retired allowlist for ui-type-scale', () => {
  const r = makeRepo({
    'packages/terminal-os-model/src/tokens/registry.ts': registry,
    'packages/ui-shell/src/terminal-os/ok.ts': 'export const s = `.a { font-size: var(--ui-text); }`\n',
    'scripts/checks/ui-type-scale.allow.json': '[]\n',
  })
  try {
    const res = r.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /allowlist retired/)
  } finally {
    r.dispose()
  }
})

test('fails loudly when 0 UI source files are scanned or token registry is missing', () => {
  const r = makeRepo({
    'packages/terminal-os-model/src/tokens/registry.ts': registry,
    'README.md': 'empty\n',
  })
  try {
    const res = r.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /scanned 0 UI source files/)
  } finally {
    r.dispose()
  }
  const rMissing = makeRepo({ 'README.md': 'empty\n' })
  try {
    const res = rMissing.run(check.name)
    assert.equal(res.status, 1)
    assert.match(res.text, /missing token registry/)
  } finally {
    rMissing.dispose()
  }
})
