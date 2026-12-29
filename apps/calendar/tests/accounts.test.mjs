// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test';
import assert from 'node:assert/strict';
import { buildHostOAuthStartPayload } from '../../mail/ui/components/settings.mjs';
import { groupOf } from './groups.mjs';

for (const providerId of ['google', 'microsoft']) {
  test(providerId + ' Calendar permission uses one opt-in Mail grant', () => {
    const input = { providerId, email: 'work@example.org' };
    const mail = buildHostOAuthStartPayload(input);
    const both = buildHostOAuthStartPayload({ ...input, calendar: true });
    assert.deepEqual(both, { ...mail, sign_in: providerId + '-calendar' });
  });
}

import { MailActions, loadUiActionsFromDisk } from '../../mail/runtime/actions.mjs';
import { fileURLToPath } from 'node:url';
test('agent CalDAV setup uses the same signed Mail action and confirmed account as the owner', async () => {
  const uiActions = loadUiActionsFromDisk(fileURLToPath(new URL('../../mail/', import.meta.url)));
  assert.ok(uiActions.some((a) => a.name === 'mail_connect_caldav'));
  assert.equal(groupOf('mail_connect_caldav', 'mail'), 'accounts');
  const account = {
    id: 'work',
    vaultAccountLabel: 'work',
    vaultBindingId: 'first',
    authKind: 'app_password',
  };
  const calls = [];
  const actions = new MailActions({
    db: {
      getAccount: () => account,
      updateCalendarBinding: (id, previous, next) => calls.push([id, previous, next]),
    },
    sync: { stopIdle() {}, startIdle() {} },
    uiActions,
    tcp: {
      connectCalendar: async (input) => {
        calls.push(input);
        return { bindingId: 'second' };
      },
    },
  });
  const input = { account: 'work', host: 'dav.example.org' };
  assert.deepEqual(actions.mailConnectCalDavPreview(input), {
    rows: [
      { label: 'Account', value: 'work' },
      { label: 'Calendar server', value: input.host },
    ],
  });
  await actions.mailConnectCalDav(input);
  assert.deepEqual(calls, [{ ...input, expected: 'first' }, ['work', 'first', 'second']]);
});

import { readFileSync } from 'node:fs';
test('row 2517: Calendar manifest declares standalone Google and Microsoft sign-in grants', () => {
  const manifest = JSON.parse(readFileSync(new URL('../app.json', import.meta.url), 'utf8'));
  const signIn = manifest.capabilities?.signIn ?? [];
  const google = signIn.find((s) => s.id === 'google');
  const microsoft = signIn.find((s) => s.id === 'microsoft');
  assert.equal(google?.credential, 'calendar-account');
  assert.deepEqual(google?.scopes, ['https://www.googleapis.com/auth/calendar']);
  assert.deepEqual(google?.endpoints, [{ host: 'www.googleapis.com', port: 443 }]);
  assert.equal(microsoft?.credential, 'calendar-account');
  assert.deepEqual(microsoft?.scopes, ['offline_access', 'https://graph.microsoft.com/Calendars.ReadWrite']);
  assert.deepEqual(microsoft?.endpoints, [{ host: 'graph.microsoft.com', port: 443 }]);
});
