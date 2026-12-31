// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'

test('blocks newly added inline rule-disable comments in OSS UI packages', () => {
  const file = 'packages/ui-shell/src/terminal-os/panel.tsx'
  const r = makeRepo({ [file]: 'export const Panel = () => null\n' })
  r.write(file, [
    '// eslint-disable-next-line react-hooks/exhaustive-deps',
    '// @ts-expect-error quick hack',
    '// @ts-ignore',
    '// @ts-nocheck',
    'export const Panel = () => null',
    '',
  ].join('\n'))
  const result = r.run('no-ui-inline-disable')
  assert.equal(result.status, 1)
  assert.match(result.text, /eslint-disable-next-line/)
  assert.match(result.text, /@ts-expect-error/)
  assert.match(result.text, /@ts-ignore/)
  assert.match(result.text, /@ts-nocheck/)
  r.dispose()
})

test('allows @vite-ignore bundler directives and ordinary comments in OSS UI packages', () => {
  const file = 'packages/ui-shell/src/load-module.ts'
  const r = makeRepo({ [file]: 'export const ok = 1\n' })
  r.write(file, [
    '// Ignore transient error during teardown.',
    'export const load = (url: string) => import(/* @vite-ignore */ url)',
    '',
  ].join('\n'))
  const result = r.run('no-ui-inline-disable')
  assert.equal(result.status, 0, result.text)
  r.dispose()
})

test('blocks trailing block-comment directives on code and CSS lines in OSS UI packages', () => {
  const tsFile = 'packages/ui-shell/src/terminal-os/panel.tsx'
  const cssFile = 'packages/ui-shell/src/terminal-os/panel.css'
  const r = makeRepo({ [tsFile]: 'export const x = 1\n', [cssFile]: '.a { color: inherit; }\n' })
  r.write(tsFile, 'export const x = 1 /* eslint-disable-line @typescript-eslint/no-explicit-any */\n')
  r.write(cssFile, '.a { color: red; /* stylelint-disable-line color-no-invalid-hex */ }\n')
  const result = r.run('no-ui-inline-disable')
  assert.equal(result.status, 1)
  assert.match(result.text, /panel\.tsx:1:.*eslint-disable-line/)
  assert.match(result.text, /panel\.css:1:.*stylelint-disable-line/)
  r.dispose()
})
