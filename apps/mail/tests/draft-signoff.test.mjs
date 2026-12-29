// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import {
  normalizeAgentDraftHtmlSignOff,
  normalizeAgentDraftSignOff,
} from '../runtime/draft-signoff.mjs';

function makeTempDb(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-r2552-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return new MailDatabase(dir);
}

test('Row 2552: dangling closing greetings receive the owner name across languages', () => {
  const cases = [
    [
      'Hola Alex,\n\n¿Te apuntas a cenar el sábado a las 20:30?\n\nUn abrazo,',
      'Elena Vance',
      'Hola Alex,\n\n¿Te apuntas a cenar el sábado a las 20:30?\n\nUn abrazo,\nElena Vance',
    ],
    [
      'Hi Alex,\n\nWould you like to come for dinner on Saturday?\n\nBest regards,\n\n',
      'Elena Vance',
      'Hi Alex,\n\nWould you like to come for dinner on Saturday?\n\nBest regards,\nElena Vance',
    ],
    [
      'Hallo Alex,\n\nKommst du am Samstag zum Abendessen?\n\nViele Grüße',
      'Elena',
      'Hallo Alex,\n\nKommst du am Samstag zum Abendessen?\n\nViele Grüße\nElena',
    ],
    [
      'Bonjour Alex,\n\nOn dîne ensemble samedi ?\n\nBien cordialement,',
      'Elena',
      'Bonjour Alex,\n\nOn dîne ensemble samedi ?\n\nBien cordialement,\nElena',
    ],
    [
      'Olá Alex,\n\nVamos jantar no sábado?\n\nUm abraço,',
      'Elena',
      'Olá Alex,\n\nVamos jantar no sábado?\n\nUm abraço,\nElena',
    ],
    [
      'Ciao Alex,\n\nCeniamo insieme sabato?\n\nCordiali saluti,',
      'Elena',
      'Ciao Alex,\n\nCeniamo insieme sabato?\n\nCordiali saluti,\nElena',
    ],
    [
      'Hi Alex,\r\n\r\nDinner Saturday?\r\n\r\nKind regards,\r\n[Your Name]',
      'Elena Vance',
      'Hi Alex,\r\n\r\nDinner Saturday?\r\n\r\nKind regards,\r\nElena Vance',
    ],
    [
      'Hola Alex,\n\n¿Cenamos?\n\nSaludos,\n[Tu nombre]',
      'Elena Vance',
      'Hola Alex,\n\n¿Cenamos?\n\nSaludos,\nElena Vance',
    ],
  ];

  for (const [input, name, expected] of cases) {
    assert.equal(normalizeAgentDraftSignOff(input, name), expected);
  }
});

test('Row 2552: when no owner name is known, dangling closing greetings and placeholders are removed cleanly', () => {
  assert.equal(
    normalizeAgentDraftSignOff('Hola Alex,\n\n¿Te apuntas a cenar el sábado?\n\nUn abrazo,', ''),
    'Hola Alex,\n\n¿Te apuntas a cenar el sábado?',
  );
  assert.equal(
    normalizeAgentDraftSignOff('Hi Alex,\n\nDinner Saturday at 8?\n\nBest regards,\n[Your Name]', ''),
    'Hi Alex,\n\nDinner Saturday at 8?',
  );
  assert.equal(
    normalizeAgentDraftSignOff('Hallo Alex,\n\nKommst du am Samstag?\n\nViele Grüße', ''),
    'Hallo Alex,\n\nKommst du am Samstag?',
  );
});

test('Row 2552: already-signed drafts, standalone complete closings, and single-line greetings stay untouched', () => {
  const unchanged = [
    'Hi Alex,\n\nDinner Saturday?\n\nBest regards,\nElena Vance',
    'Hola Alex,\n\n¿Cenamos?\n\nUn abrazo,\nAna',
    'Hi Alex,\n\nSee you Saturday at 8!',
    'Hi Alex,\n\nThanks!',
    'Hola Alex,\n\nMuchas gracias.',
    'Thanks,',
    'Best regards,',
  ];
  for (const body of unchanged) {
    assert.equal(normalizeAgentDraftSignOff(body, 'Elena Vance'), body);
    assert.equal(normalizeAgentDraftSignOff(body, ''), body);
  }
});

test('Row 2552: HTML agent drafts mirror sign-off completion and cut-off removal', () => {
  assert.equal(
    normalizeAgentDraftHtmlSignOff('<p>Hola Alex,</p><p>¿Cenamos?</p><p>Un abrazo,</p>', 'Elena Vance'),
    '<p>Hola Alex,</p><p>¿Cenamos?</p><p>Un abrazo,<br>Elena Vance</p>',
  );
  assert.equal(
    normalizeAgentDraftHtmlSignOff('<p>Hi Alex,</p><p>Best regards,</p><p>[Your Name]</p>', 'Elena & Co'),
    '<p>Hi Alex,</p><p>Best regards,</p><p>Elena &amp; Co</p>',
  );
  assert.equal(
    normalizeAgentDraftHtmlSignOff('<p>Hi Alex,</p><p>Dinner?</p><p>Best regards,</p>', ''),
    '<p>Hi Alex,</p><p>Dinner?</p>',
  );
  assert.equal(
    normalizeAgentDraftHtmlSignOff('<p>Hi Alex,</p><p>Best regards,<br>Elena</p>', 'Elena Vance'),
    '<p>Hi Alex,</p><p>Best regards,<br>Elena</p>',
  );
});

test('Row 2552: mailAccounts and mailDraft resolve senderName from identity, displayName, and Contacts My Card', async (t) => {
  const db = makeTempDb(t);
  const contacts = {
    async lookup({ email }) {
      if (email === 'oauth@example.test') {
        return [{ id: 'me-1', name: 'Elena Vance', emails: [{ address: 'oauth@example.test' }], phones: [], isMe: true }];
      }
      return [];
    },
    async search() {
      return [{ id: 'me-1', name: 'Elena Vance', emails: [{ address: 'oauth@example.test' }], phones: [], isMe: true }];
    },
  };
  const actions = new MailActions({ db, sync: {}, outbox: {}, uiActions: [], contacts });

  // OAuth account whose provider label ("Gmail / Google Workspace") is stripped -> falls back to My Card.
  await actions.mailAccountRegister({
    id: 'acc-oauth',
    email: 'oauth@example.test',
    displayName: 'Gmail / Google Workspace',
    vaultAccountLabel: 'elena-oauth',
    providerId: 'google',
    authKind: 'oauth2',
    imap: { host: 'imap.example.test', port: 993, tls: true },
    smtp: { host: 'smtp.example.test', port: 465, tls: true },
  });

  await actions.refreshOwnerSenderNames('acc-oauth');
  const listedOauth = actions.mailAccounts().accounts.find((a) => a.id === 'acc-oauth');
  assert.equal(listedOauth.displayName, 'oauth@example.test');
  assert.equal(listedOauth.senderName, 'Elena Vance');

  const agentDraft = actions.mailDraft({
    accountId: 'acc-oauth',
    to: ['alex@example.test'],
    subject: 'Cena el sábado',
    textBody: 'Hola Alex,\n\n¿Cenamos el sábado?\n\nUn abrazo,',
  });
  assert.equal(agentDraft.sendSnapshot.from, 'Elena Vance <oauth@example.test>');
  assert.equal(
    agentDraft.sendSnapshot.textBody,
    'Hola Alex,\n\n¿Cenamos el sábado?\n\nUn abrazo,\nElena Vance',
  );

  // Identity name edited via preferences takes priority over My Card fallback.
  actions.mailPreferences({
    update: {
      identitiesByAccount: {
        'acc-oauth': [
          {
            id: 'id-acc-oauth-default',
            accountId: 'acc-oauth',
            name: 'Dra. Elena Vance',
            email: 'oauth@example.test',
            signatureText: 'Elena',
            isDefault: true,
          },
        ],
      },
    },
  });
  const listedEdited = actions.mailAccounts().accounts.find((a) => a.id === 'acc-oauth');
  assert.equal(listedEdited.senderName, 'Dra. Elena Vance');
  assert.equal(listedEdited.signatureText, 'Elena');

  // Human Compose UI autosave (openCompose: false) must never alter in-progress text.
  const humanAutosave = actions.mailDraft({
    accountId: 'acc-oauth',
    to: ['alex@example.test'],
    subject: 'Typing',
    openCompose: false,
    textBody: 'Hola Alex,\n\nUn abrazo,',
  });
  assert.equal(humanAutosave.sendSnapshot.textBody, 'Hola Alex,\n\nUn abrazo,');
});

test('Row 2552: deleting or clearing Contacts My Card clears cached senderName on next refresh', async (t) => {
  const db = makeTempDb(t);
  let myCardPresent = true;
  const contacts = {
    async lookup({ email }) {
      if (myCardPresent && email === 'oauth@example.test') {
        return [{ id: 'me-1', name: 'Elena Vance', emails: [{ address: 'oauth@example.test' }], phones: [], isMe: true }];
      }
      return [];
    },
    async search() {
      return myCardPresent
        ? [{ id: 'me-1', name: 'Elena Vance', emails: [{ address: 'oauth@example.test' }], phones: [], isMe: true }]
        : [];
    },
  };
  const actions = new MailActions({ db, sync: {}, outbox: {}, uiActions: [], contacts });
  await actions.mailAccountRegister({
    id: 'acc-oauth',
    email: 'oauth@example.test',
    displayName: 'Gmail / Google Workspace',
    vaultAccountLabel: 'elena-oauth',
    providerId: 'google',
    authKind: 'oauth2',
    imap: { host: 'imap.example.test', port: 993, tls: true },
    smtp: { host: 'smtp.example.test', port: 465, tls: true },
  });

  // First refresh sees My Card -> senderName populated and draft signed.
  await actions.refreshOwnerSenderNames('acc-oauth');
  assert.equal(actions.mailAccounts().accounts[0].senderName, 'Elena Vance');
  const signed = actions.mailDraft({
    accountId: 'acc-oauth',
    to: ['alex@example.test'],
    subject: 'Dinner',
    textBody: 'Hi Alex,\n\nDinner Saturday?\n\nBest regards,',
  });
  assert.equal(signed.sendSnapshot.from, 'Elena Vance <oauth@example.test>');
  assert.equal(signed.sendSnapshot.textBody, 'Hi Alex,\n\nDinner Saturday?\n\nBest regards,\nElena Vance');

  // After My Card is deleted, the next refresh clears cached sender names and drafts use unknown-name fallback.
  myCardPresent = false;
  await actions.refreshOwnerSenderNames('acc-oauth');
  assert.equal(actions.mailAccounts().accounts[0].senderName, '');
  const unsigned = actions.mailDraft({
    accountId: 'acc-oauth',
    to: ['alex@example.test'],
    subject: 'Dinner',
    textBody: 'Hi Alex,\n\nDinner Saturday?\n\nBest regards,',
  });
  assert.equal(unsigned.sendSnapshot.from, 'oauth@example.test');
  assert.equal(unsigned.sendSnapshot.textBody, 'Hi Alex,\n\nDinner Saturday?');
});
