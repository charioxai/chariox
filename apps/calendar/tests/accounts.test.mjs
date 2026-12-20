import test from 'node:test';
import assert from 'node:assert/strict';
import { buildHostOAuthStartPayload } from '../../mail/ui/components/settings.mjs';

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
