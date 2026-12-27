// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import { test } from 'node:test'
import { makeRepo } from '../lib/check-fixture.mjs'

const cleanFiles = {
  'scripts/checks/ui-notice-origins.allow.json': '[]\n',
  'packages/ui-shell/src/terminal-os/shell-toasts.tsx': 'import { Toast } from "./toast.js"\nexport const ShellToasts = () => <Toast />\n',
  'packages/ui-shell/src/terminal-os/example-view.tsx': 'export const ok = (notify: (m: string, o: string) => void) => () => notify("Saved", "user-action")\n',
}

test('ui-notice-origins passes when only shell-toasts renders Toast and user-action notices stay out of effects', () => {
  const r = makeRepo(cleanFiles)
  try {
    assert.equal(r.run('ui-notice-origins').status, 0)
  } finally { r.dispose() }
})

test('ui-notice-origins flags direct Toast import/render outside shell-toasts and user-action notices inside useEffect', () => {
  const r = makeRepo(cleanFiles)
  try {
    r.write('packages/ui-shell/src/terminal-os/rogue.tsx', 'import { Toast } from "./toast.js"\nexport const Rogue = () => <Toast />\n')
    const directToast = r.run('ui-notice-origins')
    assert.equal(directToast.status, 1)
    assert.match(directToast.text, /only terminal-os\/shell-toasts\.tsx may import the raw toast/)
    assert.match(directToast.text, /only terminal-os\/shell-toasts\.tsx may render <Toast>/)

    r.write('packages/ui-shell/src/terminal-os/rogue.tsx', 'useEffect(() => { notify("Oops", "user-action") }, [])\n')
    const bgNotice = r.run('ui-notice-origins')
    assert.equal(bgNotice.status, 1)
    assert.match(bgNotice.text, /background work cannot raise a user-action notice/)

    r.write('packages/ui-shell/src/terminal-os/rogue.tsx', "useEffect(() => { notify('Oops', 'user-action') }, [])\n")
    const bgNoticeSingle = r.run('ui-notice-origins')
    assert.equal(bgNoticeSingle.status, 1)
    assert.match(bgNoticeSingle.text, /background work cannot raise a user-action notice/)
  } finally { r.dispose() }
})
