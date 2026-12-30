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
    { name: 'Aino Korhonen Test', emails: [{ address: 'aino.korhonen.test@example.fi' }], otherNames: [] },
    { name: 'Virtanen, <Tri> Mikko Test', emails: [{ address: 'mikko.virtanen.test@example.fi' }], otherNames: [] },
    { name: 'Veikko Halonen Test', emails: [{ address: 'veikko.halonen.test@example.fi' }], otherNames: [] },
    { name: 'Sanna Lind Test', emails: [{ address: 'sanna.lind.test@example.fi' }], otherNames: [] },
    { name: 'Zanna Lindholm Test', emails: [{ address: 'zanna.lindholm.test@example.fi' }], otherNames: [] },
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
    displayName: 'Owner Test',
    vaultAccountLabel: 'owner-mail',
    imap: { host: 'imap.example.test', port: 993, tls: true },
    smtp: { host: 'smtp.example.test', port: 465, tls: true },
  });

  // Exact spoken Finnish name resolves to bare email address (valid in Compose chips and RFC 5322).
  const exact = await actions.mailDraft({
    accountId: 'acc-1',
    to: ['Aino Korhonen Test'],
    subject: 'Pöytävaraus',
    textBody: 'Varmistan, onko neljän hengen pöytä klo 20 kunnossa.',
  });
  assert.deepEqual(exact.sendSnapshot.to, ['aino.korhonen.test@example.fi']);

  // Display name containing commas or angle brackets still resolves to bare valid email address.
  const special = await actions.mailDraft({
    accountId: 'acc-1',
    to: ['Virtanen, <Tri> Mikko Test'],
    subject: 'Ajanvaraus',
    textBody: 'Vahvistan perjantain ajan.',
  });
  assert.deepEqual(special.sendSnapshot.to, ['mikko.virtanen.test@example.fi']);

  // Spelled-letter Finnish invented name collapses and resolves directly to bare email address.
  const spelled = await actions.mailDraft({
    accountId: 'acc-1',
    to: ['V-E-I-K-K-O H-A-L-O-N-E-N'],
    subject: 'Hei',
    textBody: 'Nähdään pian.',
  });
  assert.deepEqual(spelled.sendSnapshot.to, ['veikko.halonen.test@example.fi']);

  // One near match asks to retry with exact name.
  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Aino Koronen Test'],
        subject: 'Illallinen',
        textBody: 'Nähdään kahdeksalta.',
      }),
    (err) => err.code === 'RECIPIENT_NEAR_MATCH' && /Aino Korhonen Test/.test(err.message),
  );

  // Single-token AND multi-token prefix hits with a close-spelling sibling ask ONE short question.
  for (const query of ['Sanna', 'Sanna Lind']) {
    await assert.rejects(
      () =>
        actions.mailDraft({
          accountId: 'acc-1',
          to: [query],
          subject: 'Kokous',
          textBody: 'Huomenna kymmeneltä.',
        }),
      (err) =>
        err.code === 'RECIPIENT_AMBIGUOUS' &&
        /Sanna Lind Test/.test(err.message) &&
        /Zanna Lindholm Test/.test(err.message),
      `expected ambiguity for ${query}`,
    );
  }

  // Hit past the 50-contact cap in search('', 50) still merges with the 1-edit sibling and asks.
  const cappedActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async (query) => {
        if (!query) return [{ name: 'Sanna Lind Test', emails: [{ address: 'sanna.lind.test@example.fi' }], otherNames: [] }];
        return [{ name: 'Zanna Lindholm Test', emails: [{ address: 'zanna.lindholm.test@example.fi' }], otherNames: [] }];
      },
    },
  });
  await assert.rejects(
    () => cappedActions.mailDraft({ accountId: 'acc-1', to: ['Zanna'], subject: 'Kokoontuminen', textBody: 'Hei.' }),
    (err) =>
      err.code === 'RECIPIENT_AMBIGUOUS' &&
      /Sanna Lind Test/.test(err.message) &&
      /Zanna Lindholm Test/.test(err.message),
  );

  // Unknown name and punctuation-only input refuse as RECIPIENT_NOT_FOUND (never scanning all contacts on "...").
  let emptyQueries = 0;
  const punctActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async (query) => {
        if (!query) emptyQueries += 1;
        return book;
      },
    },
  });
  await assert.rejects(
    () => punctActions.mailDraft({ accountId: 'acc-1', to: ['...'], subject: 'Testi', textBody: 'Hei.' }),
    (err) => err.code === 'RECIPIENT_NOT_FOUND',
  );
  assert.equal(emptyQueries, 0, 'punctuation-only input must not trigger empty contacts search');

  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Tapio Koskinen Test'],
        subject: 'Hei',
        textBody: 'Lyhyt viesti.',
      }),
    (err) => err.code === 'RECIPIENT_NOT_FOUND' && /spelled/i.test(err.message),
  );

  // Contacts broker failure reports CONTACTS_UNAVAILABLE instead of false RECIPIENT_NOT_FOUND.
  const brokenActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async () => {
        throw Object.assign(new Error('contacts down'), { code: 'UNAVAILABLE' });
      },
    },
  });
  await assert.rejects(
    () => brokenActions.mailDraft({ accountId: 'acc-1', to: ['Aino Korhonen Test'], subject: 'Hei', textBody: 'Hei.' }),
    (err) => err.code === 'CONTACTS_UNAVAILABLE' && err.retryable === true,
  );

  // Compose UI draft persistence (resolveContacts: false) saves unfinished/non-email chips synchronously,
  // and draftInput() for discard-draft Undo also preserves resolveContacts: false.
  const { draftInput } = await import('../ui/components/utils.mjs');
  const uiSaved = brokenActions.mailDraft({
    accountId: 'acc-1',
    to: ['keskenerainen-osoite'],
    subject: 'Luonnos',
    textBody: 'Luonnosteksti',
    openCompose: false,
    resolveContacts: false,
  });
  assert.deepEqual(uiSaved.sendSnapshot.to, ['keskenerainen-osoite']);
  const restorePayload = draftInput({
    draftId: uiSaved.draftId,
    accountId: 'acc-1',
    identityId: uiSaved.sendSnapshot.identityId,
    to: ['keskenerainen-osoite'],
    cc: [],
    bcc: [],
    subject: 'Luonnos',
    references: [],
    textBody: 'Luonnosteksti',
    stagedParts: [],
  });
  assert.equal(restorePayload.resolveContacts, false);
  const restored = brokenActions.mailDraft(restorePayload);
  assert.deepEqual(restored.sendSnapshot.to, ['keskenerainen-osoite']);

  // Tool descriptions tell the assistant to pass spoken names directly without checking contacts first.
  const toolsJson = JSON.parse(fs.readFileSync(new URL('../schemas/tools.json', import.meta.url), 'utf8'));
  const uiActionsJson = JSON.parse(fs.readFileSync(new URL('../schemas/ui-actions.json', import.meta.url), 'utf8'));
  const draftTool = toolsJson.tools.find((tool) => tool.name === 'mail_draft');
  const sendTool = toolsJson.tools.find((tool) => tool.name === 'mail_send');
  const draftUi = uiActionsJson.uiActions.find((act) => act.name === 'mail_draft');
  assert.match(draftTool.description, /Never check contacts first/i);
  assert.match(draftTool.description, /differs only by sound or accent/i);
  assert.match(draftTool.description, /ONE short question/i);
  assert.doesNotMatch(draftTool.description, /Send\/Cancel/i);
  assert.doesNotMatch(sendTool.description, /Send\/Cancel/i);
  assert.match(sendTool.description, /to whom you sent it/i);
  assert.match(draftUi.description, /without checking contacts first/i);
});

test('mail_draft accent-folds exact matches without asking and guards sound-only near matches (invented contacts)', async (t) => {
  const fs = await import('node:fs');
  const os = await import('node:os');
  const path = await import('node:path');
  const { MailDatabase } = await import('../runtime/db.mjs');

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-draft-sound-accent-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const db = new MailDatabase(tmp);
  t.after(() => db.close());

  const book = [
    { name: 'José Morales Test', emails: [{ address: 'jose.morales.test@example.test' }], otherNames: [] },
    { name: 'Miika Halonen Test', emails: [{ address: 'miika.halonen.test@example.fi' }], otherNames: [] },
  ];
  const contacts = {
    search: async (query) => {
      const q = String(query ?? '').trim().toLowerCase();
      if (!q) return book;
      const fold = (s) => s.normalize('NFKD').replace(/\p{M}/gu, '').toLowerCase();
      return book.filter((p) => fold(p.name).includes(fold(q)));
    },
  };
  const actions = new MailActions({ db, log: { write() {} }, contacts });
  await actions.mailAccountRegister({
    id: 'acc-1',
    email: 'owner@example.test',
    displayName: 'Owner Test',
    vaultAccountLabel: 'owner-mail',
    imap: { host: 'imap.example.test', port: 993, tls: true },
    smtp: { host: 'smtp.example.test', port: 465, tls: true },
  });

  // Accent-only difference resolves as a unique exact match without asking.
  const accented = await actions.mailDraft({
    accountId: 'acc-1',
    to: ['Jose Morales Test'],
    subject: 'Nota',
    textBody: 'Hola.',
  });
  assert.deepEqual(accented.sendSnapshot.to, ['jose.morales.test@example.test']);

  // Single sound/spelling near match refuses with RECIPIENT_NEAR_MATCH and sound/accent guard.
  const draftsBefore = db.listDrafts({ accountId: 'acc-1' }).length;
  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Mikka Halonen Test'],
        subject: 'Hei',
        textBody: 'Tavataan pian.',
      }),
    (err) =>
      err.code === 'RECIPIENT_NEAR_MATCH' &&
      /Miika Halonen Test/.test(err.message) &&
      /differs only by sound or accent/i.test(err.message) &&
      /Nothing was drafted/.test(err.message),
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, draftsBefore);

  // A near-matched contact with 2+ distinct email addresses must refuse as RECIPIENT_AMBIGUOUS
  // listing all unique emails (never RECIPIENT_NEAR_MATCH inviting silent retry with emails[0]).
  const multiBook = [
    {
      name: 'Tuomas Multi Test',
      emails: [
        { address: 'tuomas.home@example.fi' },
        { address: 'tuomas.work@example.fi' },
        { address: 'TUOMAS.HOME@example.fi' },
      ],
      otherNames: [],
    },
    {
      name: 'Tuomas Other Test',
      emails: [{ address: 'tuomas.other@example.fi' }],
      otherNames: [],
    },
  ];
  const multiNearOnlyActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async (query) => {
        const q = String(query ?? '').trim().toLowerCase();
        if (!q) return [multiBook[0]];
        return [multiBook[0]].filter((p) => p.name.toLowerCase().includes(q));
      },
    },
  });
  await assert.rejects(
    () =>
      multiNearOnlyActions.mailDraft({
        accountId: 'acc-1',
        to: ['Tumas Multi Test'],
        subject: 'Hei',
        textBody: 'Viesti.',
      }),
    (err) =>
      err.code === 'RECIPIENT_AMBIGUOUS' &&
      /tuomas\.home@example\.fi/.test(err.message) &&
      /tuomas\.work@example\.fi/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
  );
  // Multi-candidate ambiguity also lists all unique emails for each candidate.
  const multiAmbigActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async (query) => {
        const q = String(query ?? '').trim().toLowerCase();
        if (!q) return multiBook;
        return multiBook.filter((p) => p.name.toLowerCase().includes(q));
      },
    },
  });
  await assert.rejects(
    () =>
      multiAmbigActions.mailDraft({
        accountId: 'acc-1',
        to: ['Tuomas'],
        subject: 'Hei',
        textBody: 'Viesti.',
      }),
    (err) =>
      err.code === 'RECIPIENT_AMBIGUOUS' &&
      /tuomas\.home@example\.fi/.test(err.message) &&
      /tuomas\.work@example\.fi/.test(err.message) &&
      /tuomas\.other@example\.fi/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, draftsBefore);
});

test('mail_draft refuses ambiguous multi-email, duplicate-name, and cc/bcc names without saving a draft, and deduplicates case-only duplicate emails', async (t) => {
  const fs = await import('node:fs');
  const os = await import('node:os');
  const path = await import('node:path');
  const { MailDatabase } = await import('../runtime/db.mjs');

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-draft-ambig-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const db = new MailDatabase(tmp);
  t.after(() => db.close());

  const book = [
    { name: 'Aino Korhonen Test', emails: [{ address: 'aino.korhonen.test@example.fi' }], otherNames: [] },
    {
      name: 'Matti Meikäläinen Test',
      emails: [{ address: 'matti.home@example.fi' }, { address: 'matti.work@example.fi' }],
      otherNames: [],
    },
    {
      name: 'Liisa Case Test',
      emails: [{ address: 'Liisa.Case@Example.fi' }, { address: 'liisa.case@example.fi' }],
      otherNames: [],
    },
    { name: 'Kaisa Korhonen Test', emails: [{ address: 'kaisa.one@example.fi' }], otherNames: [] },
    { name: 'Kaisa Korhonen Test', emails: [{ address: 'kaisa.two@example.fi' }], otherNames: [] },
    { name: 'Sanna Lind Test', emails: [{ address: 'sanna.lind.test@example.fi' }], otherNames: [] },
    { name: 'Zanna Lindholm Test', emails: [{ address: 'zanna.lindholm.test@example.fi' }], otherNames: [] },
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
    displayName: 'Owner Test',
    vaultAccountLabel: 'owner-mail',
    imap: { host: 'imap.example.test', port: 993, tls: true },
    smtp: { host: 'smtp.example.test', port: 465, tls: true },
  });

  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, 0);

  // 1. One contact with two distinct email addresses must refuse without saving any draft.
  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Matti Meikäläinen Test'],
        subject: 'Kokous',
        textBody: 'Hei Matti.',
      }),
    (err) =>
      err.code === 'RECIPIENT_AMBIGUOUS' &&
      /matti\.home@example\.fi/.test(err.message) &&
      /matti\.work@example\.fi/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, 0);

  // 2. Two contacts sharing the exact same name must refuse without saving any draft.
  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Kaisa Korhonen Test'],
        subject: 'Kokous',
        textBody: 'Hei Kaisa.',
      }),
    (err) =>
      err.code === 'RECIPIENT_AMBIGUOUS' &&
      /kaisa\.one@example\.fi/.test(err.message) &&
      /kaisa\.two@example\.fi/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, 0);

  // 3. Ambiguous recipient in cc or bcc (even with valid `to`) must refuse without saving any draft.
  for (const field of ['cc', 'bcc']) {
    await assert.rejects(
      () =>
        actions.mailDraft({
          accountId: 'acc-1',
          to: ['Aino Korhonen Test'],
          [field]: ['Sanna'],
          subject: 'Kokous',
          textBody: 'Hei kaikille.',
        }),
      (err) => err.code === 'RECIPIENT_AMBIGUOUS' && /Nothing was drafted/.test(err.message),
      `ambiguous ${field} must refuse`,
    );
  }
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, 0);

  // 4. Case-only duplicate email addresses on one contact resolve cleanly instead of false ambiguity.
  const deduped = await actions.mailDraft({
    accountId: 'acc-1',
    to: ['Liisa Case Test'],
    subject: 'Hei',
    textBody: 'Nähdään pian.',
  });
  assert.deepEqual(deduped.sendSnapshot.to, ['Liisa.Case@Example.fi']);
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, 1);

  // 5. Partial prefix like "Al" must NOT auto-draft to "Alice Jones" — must return RECIPIENT_NEAR_MATCH.
  const prefixBook = [{ name: 'Alice Jones', emails: [{ address: 'alice.jones@example.test' }], otherNames: [] }];
  const prefixActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async (query) => {
        const q = String(query ?? '').trim().toLowerCase();
        if (!q) return prefixBook;
        return prefixBook.filter((p) => p.name.toLowerCase().includes(q));
      },
    },
  });
  await assert.rejects(
    () =>
      prefixActions.mailDraft({
        accountId: 'acc-1',
        to: ['Al'],
        subject: 'Hello',
        textBody: 'Quick note.',
      }),
    (err) =>
      err.code === 'RECIPIENT_NEAR_MATCH' &&
      /Alice Jones/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, 1);

  // 6. Non-exact whole-token match in a capped (>50) book must return RECIPIENT_NEAR_MATCH instead
  //    of silently auto-drafting when a sibling past the 50-contact scan cap could be missed.
  const largeBook = Array.from({ length: 50 }, (_, idx) => ({
    name: `Filler Contact ${idx + 1}`,
    emails: [{ address: `filler${idx + 1}@example.test` }],
    otherNames: [],
  }));
  const largeBookActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async (query) => {
        if (!query) return largeBook;
        return [{ name: 'Alice Jones', emails: [{ address: 'alice.jones@example.test' }], otherNames: [] }];
      },
    },
  });
  await assert.rejects(
    () =>
      largeBookActions.mailDraft({
        accountId: 'acc-1',
        to: ['Alice'],
        subject: 'Hello',
        textBody: 'Quick note.',
      }),
    (err) =>
      err.code === 'RECIPIENT_NEAR_MATCH' &&
      /Alice Jones/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, 1);
});

test('M2755: second request after near match (cancel, changed name, existing draftId version fence, and 50+ contact cap)', async (t) => {
  const fs = await import('node:fs');
  const os = await import('node:os');
  const path = await import('node:path');
  const { MailDatabase } = await import('../runtime/db.mjs');

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-draft-second-req-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));
  const db = new MailDatabase(tmp);
  t.after(() => db.close());

  const book = [
    { name: 'Aino Korhonen Test', emails: [{ address: 'aino.korhonen.test@example.fi' }], otherNames: [] },
    { name: 'Veikko Halonen Test', emails: [{ address: 'veikko.halonen.test@example.fi' }], otherNames: [] },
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
    displayName: 'Owner Test',
    vaultAccountLabel: 'owner-mail',
    imap: { host: 'imap.example.test', port: 993, tls: true },
    smtp: { host: 'smtp.example.test', port: 465, tls: true },
  });

  // M1 (Cancel after near match): refuses cleanly with 0 drafts and no active Compose draft.
  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Aino Koronen Test'],
        subject: 'Hei',
        textBody: 'Nähdään pian.',
      }),
    (err) =>
      err.code === 'RECIPIENT_NEAR_MATCH' &&
      /Aino Korhonen Test/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, 0);
  assert.equal(actions.activeComposeDraft, null);

  // M2a (Fresh second request changes recipient name): different near-match refuses cleanly,
  // then exact second recipient drafts ONLY to Veikko (0 drafts to Aino).
  await assert.rejects(
    () =>
      actions.mailDraft({
        accountId: 'acc-1',
        to: ['Veiko Halonen Test'],
        subject: 'Hei',
        textBody: 'Tulen pian.',
      }),
    (err) =>
      err.code === 'RECIPIENT_NEAR_MATCH' &&
      /Veikko Halonen Test/.test(err.message) &&
      !/Aino Korhonen Test/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, 0);

  const veikkoDraft = await actions.mailDraft({
    accountId: 'acc-1',
    to: ['Veikko Halonen Test'],
    subject: 'Hei',
    textBody: 'Tulen pian.',
  });
  assert.deepEqual(veikkoDraft.sendSnapshot.to, ['veikko.halonen.test@example.fi']);
  const afterM2a = db.listDrafts({ accountId: 'acc-1' });
  assert.equal(afterM2a.length, 1);
  assert.equal(
    afterM2a.some((d) => JSON.stringify(d).includes('aino.korhonen.test@example.fi')),
    false,
    'cancelled/changed near-match Aino must appear in zero drafts',
  );

  // M2b (Changed recipient on existing draftId): near-match update leaves v1 untouched;
  // exact update bumps to v2 and rejects stale v1 sendSnapshot with DRAFT_VERSION_MISMATCH.
  const ainoV1 = await actions.mailDraft({
    accountId: 'acc-1',
    to: ['Aino Korhonen Test'],
    subject: 'Kokous',
    textBody: 'Huomenna klo 10.',
  });
  assert.equal(ainoV1.draftVersion, 1);
  assert.deepEqual(ainoV1.sendSnapshot.to, ['aino.korhonen.test@example.fi']);

  await assert.rejects(
    () =>
      actions.mailDraft({
        draftId: ainoV1.draftId,
        accountId: 'acc-1',
        to: ['Veiko Halonen Test'],
        subject: 'Kokous',
        textBody: 'Huomenna klo 10.',
      }),
    (err) => err.code === 'RECIPIENT_NEAR_MATCH' && /Veikko Halonen Test/.test(err.message),
  );
  assert.equal(db.getDraft(ainoV1.draftId).version, 1, 'failed near-match update must leave draft at v1');

  const veikkoV2 = await actions.mailDraft({
    draftId: ainoV1.draftId,
    accountId: 'acc-1',
    to: ['Veikko Halonen Test'],
    subject: 'Kokous',
    textBody: 'Huomenna klo 10.',
  });
  assert.equal(veikkoV2.draftVersion, 2);
  assert.deepEqual(veikkoV2.sendSnapshot.to, ['veikko.halonen.test@example.fi']);

  await assert.rejects(
    () => actions.mailSend(ainoV1.sendSnapshot),
    (err) => err.code === 'DRAFT_VERSION_MISMATCH',
    'stale v1 snapshot for Aino must be refused after draft recipient changed to Veikko',
  );

  // M3a (Second request in a 50-entry capped book): after Alice -> RECIPIENT_NEAR_MATCH,
  // changed single-token Bob also returns RECIPIENT_NEAR_MATCH, then exact Bob Smith drafts only to Bob.
  const largeBook = [
    { name: 'Alice Jones', emails: [{ address: 'alice.jones@example.test' }], otherNames: [] },
    { name: 'Bob Smith', emails: [{ address: 'bob.smith@example.test' }], otherNames: [] },
    ...Array.from({ length: 48 }, (_, idx) => ({
      name: `Filler Contact ${idx + 1}`,
      emails: [{ address: `filler${idx + 1}@example.test` }],
      otherNames: [],
    })),
  ];
  const largeBookActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async (query) => {
        const q = String(query ?? '').trim().toLowerCase();
        if (!q) return largeBook;
        return largeBook.filter((p) => p.name.toLowerCase().includes(q));
      },
    },
  });
  const draftsBeforeM3 = db.listDrafts({ accountId: 'acc-1' }).length;
  await assert.rejects(
    () =>
      largeBookActions.mailDraft({
        accountId: 'acc-1',
        to: ['Alice'],
        subject: 'Hello',
        textBody: 'Note 1.',
      }),
    (err) => err.code === 'RECIPIENT_NEAR_MATCH' && /Alice Jones/.test(err.message),
  );
  await assert.rejects(
    () =>
      largeBookActions.mailDraft({
        accountId: 'acc-1',
        to: ['Bob'],
        subject: 'Hello',
        textBody: 'Note 2.',
      }),
    (err) =>
      err.code === 'RECIPIENT_NEAR_MATCH' &&
      /Bob Smith/.test(err.message) &&
      !/Alice Jones/.test(err.message),
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, draftsBeforeM3);

  const bobExact = await largeBookActions.mailDraft({
    accountId: 'acc-1',
    to: ['Bob Smith'],
    subject: 'Hello',
    textBody: 'Note 2.',
  });
  assert.deepEqual(bobExact.sendSnapshot.to, ['bob.smith@example.test']);
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, draftsBeforeM3 + 1);

  // M3b (52-entry book with punctuation-variant duplicate across #10 and #52):
  // Direct search finds #52 ("Aino Korhonen"), and merging the book catches #10 ("Aino, Korhonen")
  // as RECIPIENT_AMBIGUOUS instead of silently drafting to #52.
  const overflowBook = [
    ...Array.from({ length: 9 }, (_, idx) => ({
      name: `Overflow Filler ${idx + 1}`,
      emails: [{ address: `of${idx + 1}@example.test` }],
      otherNames: [],
    })),
    { name: 'Aino, Korhonen', emails: [{ address: 'aino1@example.test' }], otherNames: [] },
    ...Array.from({ length: 41 }, (_, idx) => ({
      name: `Overflow Filler ${idx + 10}`,
      emails: [{ address: `of${idx + 10}@example.test` }],
      otherNames: [],
    })),
    { name: 'Aino Korhonen', emails: [{ address: 'aino2@example.test' }], otherNames: [] },
  ];
  const overflowActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async (query, limit = 50) => {
        const q = String(query ?? '').trim().toLowerCase();
        if (!q) return overflowBook.slice(0, limit);
        return overflowBook.filter((p) => p.name.toLowerCase().includes(q)).slice(0, limit);
      },
    },
  });
  const draftsBeforeM3b = db.listDrafts({ accountId: 'acc-1' }).length;
  await assert.rejects(
    () =>
      overflowActions.mailDraft({
        accountId: 'acc-1',
        to: ['Aino. Korhonen'],
        subject: 'Hei',
        textBody: 'Tärkeä viesti.',
      }),
    (err) =>
      err.code === 'RECIPIENT_AMBIGUOUS' &&
      /Aino, Korhonen/.test(err.message) &&
      /Aino Korhonen/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
    'punctuation-variant duplicate across book must refuse as RECIPIENT_AMBIGUOUS instead of drafting to #52',
  );
  // M3c (52-entry book with zero direct hits & duplicate punctuation variant past entry #50):
  // exactFallback scans only 50 entries and MUST refuse with RECIPIENT_NEAR_MATCH when capped,
  // instead of silently auto-drafting to entry #10 while missing entry #52.
  const overflowFallbackBook = [
    ...Array.from({ length: 9 }, (_, idx) => ({
      name: `Overflow Filler ${idx + 1}`,
      emails: [{ address: `of${idx + 1}@example.test` }],
      otherNames: [],
    })),
    { name: 'Aino, Korhonen', emails: [{ address: 'aino1@example.test' }], otherNames: [] },
    ...Array.from({ length: 41 }, (_, idx) => ({
      name: `Overflow Filler ${idx + 10}`,
      emails: [{ address: `of${idx + 10}@example.test` }],
      otherNames: [],
    })),
    { name: 'Aino; Korhonen', emails: [{ address: 'aino2@example.test' }], otherNames: [] },
  ];
  const overflowFallbackActions = new MailActions({
    db,
    log: { write() {} },
    contacts: {
      search: async (query, limit = 50) => {
        const q = String(query ?? '').trim().toLowerCase();
        if (!q) return overflowFallbackBook.slice(0, limit);
        return overflowFallbackBook.filter((p) => p.name.toLowerCase().includes(q)).slice(0, limit);
      },
    },
  });
  await assert.rejects(
    () =>
      overflowFallbackActions.mailDraft({
        accountId: 'acc-1',
        to: ['Aino. Korhonen'],
        subject: 'Hei',
        textBody: 'Tärkeä viesti.',
      }),
    (err) =>
      err.code === 'RECIPIENT_NEAR_MATCH' &&
      /Aino, Korhonen/.test(err.message) &&
      /Nothing was drafted/.test(err.message),
    'exactFallback at BOOK_SCAN_LIMIT must not silently auto-draft when a duplicate past #50 could be missed',
  );
  assert.equal(db.listDrafts({ accountId: 'acc-1' }).length, draftsBeforeM3b);
});
