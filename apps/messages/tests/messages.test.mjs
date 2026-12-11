import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { loadUiActionsFromDisk, MessagesActions } from '../runtime/actions.mjs';
import { MessagesDatabase } from '../runtime/db.mjs';
import {
  measureSmsSegments,
  normalizePhoneNumber,
  phoneNumbersMatch,
  smsFingerprint,
} from '../runtime/phone-number.mjs';
import { StandingRulesEngine } from '../runtime/standing-rules.mjs';

const APP_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function makeTempDir() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-messages-test-'));
}

function makeMockDevice({ contacts = [], modemMessages = [] } = {}) {
  const sent = [];
  const deleted = [];
  let nextSmsId = 100;
  return {
    sent,
    deleted,
    modemMessages,
    async call(command) {
      if (command.op === 'contacts' && command.action === 'list') {
        const q = (command.query || '').toLowerCase();
        const matched = q
          ? contacts.filter(
              (c) =>
                c.name.toLowerCase().includes(q) ||
                c.phones.some((p) => p.number.toLowerCase().includes(q) || phoneNumbersMatch(p.number, q)),
            )
          : contacts;
        return { op: 'contacts', contacts: { kind: 'list', contacts: matched, total: matched.length } };
      }
      if (command.op === 'messaging' && command.action === 'list') {
        return { op: 'messaging', messaging: { kind: 'list', messages: [...modemMessages] } };
      }
      if (command.op === 'messaging' && command.action === 'send') {
        const id = `/org/freedesktop/ModemManager1/SMS/${nextSmsId++}`;
        const msg = {
          id,
          number: command.number,
          text: command.text,
          direction: 'outgoing',
          state: 'sent',
          timestamp: '2026-12-11T10:00:00Z',
        };
        sent.push(msg);
        modemMessages.push(msg);
        return { op: 'messaging', messaging: { kind: 'sent', message: msg } };
      }
      if (command.op === 'messaging' && command.action === 'delete') {
        deleted.push(command.id);
        const idx = modemMessages.findIndex((m) => m.id === command.id);
        if (idx >= 0) modemMessages.splice(idx, 1);
        return { op: 'messaging', messaging: { kind: 'deleted', id: command.id } };
      }
      throw new Error(`Unexpected device command: ${JSON.stringify(command)}`);
    },
  };
}

test('phone number normalization, matching, segments, and deduplication fingerprint', () => {
  assert.equal(normalizePhoneNumber('+49 170-123 4567'), '+491701234567');
  assert.equal(normalizePhoneNumber('0049 170 1234567'), '+491701234567');
  assert.equal(normalizePhoneNumber('DHL'), 'DHL');
  assert.equal(phoneNumbersMatch('+49 170 1234567', '0170-1234567'), true);
  assert.equal(phoneNumbersMatch('+491701234567', '+491709999999'), false);
  assert.equal(
    smsFingerprint('+49 170 1234567', '2026-12-11T09:00:00Z', 'Hello'),
    smsFingerprint('+491701234567', '2026-12-11T09:00:00Z', 'Hello'),
  );
  assert.deepEqual(measureSmsSegments('Hello world'), {
    encoding: 'gsm7',
    length: 11,
    segments: 1,
    remaining: 149,
  });
  const unicode = measureSmsSegments('Hello 👋');
  assert.equal(unicode.encoding, 'ucs2');
  assert.equal(unicode.segments, 1);
});

test('sync groups SMS per contact across formatted number variants and deduplicates across restart (AP-02)', async () => {
  const dir = makeTempDir();
  try {
    const emitted = [];
    const device = makeMockDevice({
      contacts: [
        { id: 'c-alice', name: 'Alice Meyer', phones: [{ number: '+49 170 1234567', label: 'mobile' }] },
      ],
      modemMessages: [
        {
          id: '/org/freedesktop/ModemManager1/SMS/1',
          number: '01701234567',
          text: 'Are we still on for lunch?',
          direction: 'incoming',
          state: 'received',
          timestamp: '2026-12-11T09:10:00Z',
        },
      ],
    });
    const events = { async emit(ev) { emitted.push(ev); } };

    // First boot: sync ingests SMS, resolves Alice Meyer, emits sms_received once.
    const db1 = new MessagesDatabase(dir);
    const rules1 = new StandingRulesEngine({ db: db1 });
    const actions1 = new MessagesActions({ db: db1, rules: rules1, device, events });
    const sync1 = await actions1.messagesSync();
    assert.equal(sync1.newIncoming, 1);
    assert.equal(emitted.length, 1);
    assert.equal(emitted[0].eventName, 'sms_received');
    assert.equal(emitted[0].payload.contactName, 'Alice Meyer');
    assert.equal(sync1.threads.length, 1);
    assert.equal(sync1.threads[0].threadId, 'contact:c-alice');
    assert.equal(sync1.threads[0].unreadCount, 1);
    db1.close();

    // Simulated kernel/app restart on the same SQLite store: re-sync must NOT re-emit sms_received!
    const db2 = new MessagesDatabase(dir);
    const rules2 = new StandingRulesEngine({ db: db2 });
    const actions2 = new MessagesActions({ db: db2, rules: rules2, device, events });
    const sync2 = await actions2.messagesSync();
    assert.equal(sync2.newIncoming, 0);
    assert.equal(emitted.length, 1, 'restarted app must not re-emit already-ingested SMS');

    // Reply via threadId sends to normalized number and appends into Alice's thread.
    const preview = await actions2.messagesSendPreview({
      threadId: 'contact:c-alice',
      text: 'Yes, see you at 12:30!',
    });
    assert.equal(preview.contactName, 'Alice Meyer');
    assert.equal(preview.preview.rows[0].value, 'Alice Meyer (01701234567)');

    const sent = await actions2.messagesReply({
      threadId: 'contact:c-alice',
      text: 'Yes, see you at 12:30!',
    });
    assert.equal(device.sent.length, 1);
    assert.equal(sent.message.direction, 'outgoing');

    const read = actions2.messagesRead({ threadId: 'contact:c-alice', markRead: true });
    assert.equal(read.thread.unreadCount, 0);
    assert.equal(read.messages.length, 2);

    const summary = actions2.messagesSummarizeThread({ threadId: 'contact:c-alice' });
    assert.equal(summary.stats.incomingCount, 1);
    assert.equal(summary.stats.outgoingCount, 1);
    assert.equal(summary.stats.unreadCount, 0);
    db2.close();
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('standing rules evaluate incoming SMS (tag, draft_reply, mark_read) and record audit activity', async () => {
  const dir = makeTempDir();
  try {
    const device = makeMockDevice({
      modemMessages: [
        {
          id: '/org/freedesktop/ModemManager1/SMS/2',
          number: 'DHL',
          text: 'Your parcel arrives today between 14:00 and 16:00',
          direction: 'incoming',
          state: 'received',
          timestamp: '2026-12-11T09:20:00Z',
        },
      ],
    });
    const db = new MessagesDatabase(dir);
    const rules = new StandingRulesEngine({ db });
    const actions = new MessagesActions({ db, rules, device });

    actions.messagesRuleSave({
      name: 'Tag delivery alerts',
      enabled: true,
      match: { senderContains: 'DHL', textContains: 'parcel' },
      actions: [
        { type: 'tag', tag: 'delivery' },
        { type: 'draft_reply', replyText: 'Thanks for the delivery update.' },
      ],
    });

    const sync = await actions.messagesSync();
    assert.equal(sync.newIncoming, 1);
    const thread = sync.threads[0];
    assert.deepEqual(thread.tags, ['delivery']);
    assert.equal(thread.draftReply, 'Thanks for the delivery update.');
    assert.equal(actions.messagesRulesList().rules[0].runCount, 1);

    const activity = actions.messagesActivityLog().activity;
    assert.equal(activity.length, 2);
    assert.ok(activity.some((a) => a.actionType === 'tag'));
    assert.ok(activity.some((a) => a.actionType === 'draft_reply'));
    db.close();
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('manifest and ui-actions enforce StandingClass::SendMessage and device capability', () => {
  const manifest = JSON.parse(fs.readFileSync(path.join(APP_ROOT, 'app.json'), 'utf8'));
  assert.equal(manifest.appId, 'com.chariox.messages');
  assert.deepEqual(manifest.capabilities.device.areas, ['contacts', 'modem']);
  assert.ok(manifest.requiredFeatures.includes('device'));
  const sortedIdem = [...manifest.idempotentTools].sort();
  assert.deepEqual(manifest.idempotentTools, sortedIdem);

  const uiActions = loadUiActionsFromDisk(APP_ROOT);
  const sendAction = uiActions.find((a) => a.name === 'messages_send');
  const replyAction = uiActions.find((a) => a.name === 'messages_reply');
  assert.equal(sendAction.effect, 'person_confirmed');
  assert.equal(sendAction.confirmationView, 'messages_send_preview');
  assert.equal(sendAction.standing.class, 'send_message');
  assert.equal(replyAction.effect, 'person_confirmed');
  assert.equal(replyAction.confirmationView, 'messages_send_preview');
  assert.equal(replyAction.standing.class, 'send_message');
});
