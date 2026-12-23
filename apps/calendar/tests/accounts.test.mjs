import test from 'node:test';
import assert from 'node:assert/strict';
import { buildHostOAuthStartPayload } from '../../mail/ui/components/settings.mjs';
import { groupOf } from './groups.mjs';

for (const [providerId, host, scope] of [
  ['google', 'www.googleapis.com', 'https://www.googleapis.com/auth/calendar'],
  ['microsoft', 'graph.microsoft.com', 'https://graph.microsoft.com/Calendars.ReadWrite'],
]) {
  test(providerId + ' Calendar permission uses one opt-in Mail grant', () => {
    const input = {
      providerId,
      email: 'work@example.org',
      imap: { host: 'imap.example.org', port: 993 },
      smtp: { host: 'smtp.example.org', port: 465 },
    };
    const mail = buildHostOAuthStartPayload(input);
    const both = buildHostOAuthStartPayload({ ...input, calendar: true });
    assert.equal(mail.vault_credential_id, both.vault_credential_id);
    assert.deepEqual(both.scopes, [...mail.scopes, scope]);
    assert.deepEqual(both.tcp_endpoints, [...mail.tcp_endpoints, { host, port: 443 }]);
    assert.equal(both.bind_on_complete.credential, 'mail-calendar');
    assert.equal(mail.bind_on_complete.credential, 'mail-account');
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
      { label: 'CalDAV server', value: input.host },
    ],
  });
  await actions.mailConnectCalDav(input);
  assert.deepEqual(calls, [{ ...input, expected: 'first' }, ['work', 'first', 'second']]);
});
