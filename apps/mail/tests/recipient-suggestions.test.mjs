import assert from 'node:assert/strict';
import test from 'node:test';
import { MailActions } from '../runtime/actions.mjs';
import { createComposerController } from '../ui/components/composer.mjs';

function fakeEl() {
  const listeners = [];
  const el = {
    value: '',
    dataset: {},
    style: {},
    children: [],
    classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
    addEventListener: (type, fn) => listeners.push([type, fn]),
    removeEventListener() {},
    setAttribute() {},
    getAttribute: () => null,
    append: (...nodes) => el.children.push(...nodes),
    replaceChildren: (...nodes) => {
      el.children = nodes;
    },
    insertBefore() {},
    querySelectorAll: () => [],
    focus() {},
    blur() {},
    remove() {},
    type(text) {
      el.value = text;
      for (const [type, fn] of listeners) if (type === 'input') fn({ type, target: el });
    },
  };
  return el;
}

function composerWith(t, callBackend) {
  const before = globalThis.document;
  globalThis.document = { createElement: fakeEl, addEventListener() {}, removeEventListener() {} };
  t.after(() => {
    globalThis.document = before;
  });
  const els = {};
  for (const name of [
    'modalEl', 'titleEl', 'identityBtnEl', 'identityLabelEl', 'identityMenuEl', 'toWrapEl', 'toInputEl', 'ccWrapEl',
    'ccInputEl', 'bccWrapEl', 'bccInputEl', 'subjectInputEl', 'modeToggleBtnEl', 'formatBarEl', 'plainTextareaEl',
    'htmlEditorEl', 'dropzoneEl', 'fileInputEl', 'attachmentsEl', 'readReceiptEl', 'scheduleInputEl',
    'autosaveStatusEl', 'correspondentDatalistEl', 'saveDraftBtnEl', 'discardBtnEl', 'sendBtnEl', 'closeBtnEl',
    'outboxModalEl', 'outboxListEl', 'outboxFlushBtnEl', 'outboxCloseBtnEl',
  ]) els[name] = fakeEl();
  const composer = createComposerController({ ...els, callBackend, callbacks: { getPreferences: () => ({}) } });
  composer.open({
    accounts: [{ id: 'a', email: 'me@example.com' }],
    identitiesByAccount: {},
    messages: [{ from: { address: 'ada@example.com' }, to: [] }, { from: { address: 'shop@example.com' }, to: [] }],
  });
  t.after(() => composer.close());
  return { ...els, offered: () => els.correspondentDatalistEl.children.map(({ value, label }) => [label, value]) };
}

const settle = (ms = 200) => new Promise((resolve) => setTimeout(resolve, ms));

test('typing a recipient offers matching contacts by name, before the addresses of received mail', async (t) => {
  const asked = [];
  const els = composerWith(t, async (tool, input) => {
    if (tool !== 'mail_people') return {};
    asked.push(input.query);
    return { people: [{ name: 'Ada Example', address: 'Ada@example.com' }] };
  });
  assert.deepEqual(els.offered(), [[undefined, 'ada@example.com'], [undefined, 'shop@example.com']]);
  els.toInputEl.type('a');
  els.toInputEl.type('ada');
  await settle();
  assert.deepEqual(asked, ['ada'], 'one question for what is typed in one go');
  assert.deepEqual(els.offered(), [['Ada Example', 'Ada@example.com'], [undefined, 'shop@example.com']]);
  els.toInputEl.type('');
  assert.equal(els.offered()[0][1], 'ada@example.com', 'an empty field shows the usual addresses again');
});

test('a late answer does not replace a newer one, and without contacts the usual addresses stay', async (t) => {
  let answerFirst;
  const els = composerWith(t, (tool, { query } = {}) => {
    if (tool !== 'mail_people') return Promise.resolve({});
    if (query === 'a') return new Promise((resolve) => { answerFirst = resolve; });
    return Promise.reject(new Error('not available'));
  });
  els.ccInputEl.type('a');
  await settle();
  els.ccInputEl.type('ad');
  await settle();
  answerFirst({ people: [{ name: 'Late', address: 'late@example.com' }] });
  await settle(0);
  assert.deepEqual(els.offered(), [[undefined, 'ada@example.com'], [undefined, 'shop@example.com']]);
});

test('mail_people answers one entry per address, and nothing when contacts cannot be read', async () => {
  const logged = [];
  const log = { write: (...line) => logged.push(line) };
  const people = [
    { name: 'Ada Example', emails: [{ address: 'ada@example.com' }, { address: 'ada@work.example' }] },
    { name: 'No Address', emails: [] },
  ];
  const withContacts = new MailActions({ db: {}, log, contacts: { search: async () => people } });
  assert.deepEqual((await withContacts.mailPeople({ query: 'ada' })).people, [
    { name: 'Ada Example', address: 'ada@example.com' },
    { name: 'Ada Example', address: 'ada@work.example' },
  ]);
  const refuse = async () => {
    throw Object.assign(new Error('about Ada'), { code: 'CAPABILITY_DENIED' });
  };
  const without = new MailActions({ db: {}, log, contacts: { search: refuse } });
  assert.deepEqual((await without.mailPeople({ query: 'Ada' })).people, []);
  assert.equal(logged.length, 1);
  assert.doesNotMatch(JSON.stringify(logged), /Ada/, 'the log does not say whom the person looked for');
});

test('mail_draft resolves spoken and spelled contact names directly, and distinguishes near/ambiguous/missing', async (t) => {
  const fs = await import('node:fs');
  const os = await import('node:os');
  const path = await import('node:path');
  const { MailDatabase } = await import('../runtime/db.mjs');

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-draft-contacts-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const db = new MailDatabase(tmp);
  t.after(() => db.close());

  const book = [
    { name: 'Bruno Alvarez', emails: [{ address: 'bruno@alvarez.example' }], otherNames: [] },
    { name: 'Veikko Halonen', emails: [{ address: 'veikko.halonen@example.fi' }], otherNames: [] },
    { name: 'Clara Lind', emails: [{ address: 'clara@lind.example' }], otherNames: [] },
    { name: 'Klara Lindholm', emails: [{ address: 'klara@lindholm.example' }], otherNames: [] },
  ];
  const contacts = {
    search: async (query) => {
      const q = String(query ?? '').trim().toLowerCase();
      if (!q) return book;
      return book.filter((p) => p.name.toLowerCase().includes(q));
    },
  };
  const actions = new MailActions({ db, log: { write() {} }, contacts });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'owner@example.test',
    displayName: 'Owner',
    vaultAccountLabel: 'owner-mail',
    imap: { host: 'imap.example.test', port: 993, tls: true },
    smtp: { host: 'smtp.example.test', port: 465, tls: true },
  });

  // Exact spoken name resolves directly into Compose draft without pre-checking contacts.
  const exact = await actions.mailDraft({
    accountId: 'acc-1',
    to: ['Bruno Alvarez'],
    subject: 'Table confirmation',
    textBody: 'Checking if the table for four at eight is confirmed.',
  });
  assert.deepEqual(exact.sendSnapshot.to, ['Bruno Alvarez <bruno@alvarez.example>']);

  // Spelled-letter Finnish invented name collapses and resolves directly.
  const spelled = await actions.mailDraft({
    accountId: 'acc-1',
    to: ['V-E-I-K-K-O H-A-L-O-N-E-N'],
    subject: 'Hello',
    textBody: 'Checking in.',
  });
  assert.deepEqual(spelled.sendSnapshot.to, ['Veikko Halonen <veikko.halonen@example.fi>']);

  // One near match asks to retry with exact name.
  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Brunno Alvares'],
        subject: 'Dinner',
        textBody: 'See you at eight.',
      }),
    (err) => err.code === 'RECIPIENT_NEAR_MATCH' && /Bruno Alvarez/.test(err.message),
  );

  // Two similar names ask ONE short question.
  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Klara'],
        subject: 'Meeting',
        textBody: 'Tomorrow at ten.',
      }),
    (err) => err.code === 'RECIPIENT_AMBIGUOUS' && /Clara Lind/.test(err.message) && /Klara Lindholm/.test(err.message),
  );

  // Unknown name says nobody matched and offers to have the name spelled.
  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Tariq Benali'],
        subject: 'Hello',
        textBody: 'Quick note.',
      }),
    (err) => err.code === 'RECIPIENT_NOT_FOUND' && /spelled/i.test(err.message),
  );

  // Tool descriptions tell the assistant to pass spoken names directly without checking contacts first.
  const toolsJson = JSON.parse(fs.readFileSync(new URL('../schemas/tools.json', import.meta.url), 'utf8'));
  const uiActionsJson = JSON.parse(fs.readFileSync(new URL('../schemas/ui-actions.json', import.meta.url), 'utf8'));
  const draftTool = toolsJson.tools.find((tool) => tool.name === 'mail_draft');
  const draftUi = uiActionsJson.uiActions.find((act) => act.name === 'mail_draft');
  assert.match(draftTool.description, /Never check contacts first/i);
  assert.match(draftTool.description, /ONE short question/i);
  assert.match(draftUi.description, /without checking contacts first/i);
});
