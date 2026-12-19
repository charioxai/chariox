import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import * as messageListMod from '../ui/components/message-list.mjs';

const MAIL_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const REPO_ROOT = path.resolve(MAIL_ROOT, '../..');

function makeFakeElement(tag = 'div') {
  const classes = new Set();
  const attrs = new Map();
  const children = [];
  return {
    tagName: tag.toUpperCase(),
    type: '',
    value: '',
    className: '',
    textContent: '',
    title: '',
    checked: false,
    disabled: false,
    dataset: {},
    style: {},
    children,
    classList: {
      add: (...c) => c.forEach((x) => classes.add(x)),
      remove: (...c) => c.forEach((x) => classes.delete(x)),
      toggle: (c, force) => {
        if (force === undefined) {
          if (classes.has(c)) classes.delete(c);
          else classes.add(c);
        } else if (force) classes.add(c);
        else classes.delete(c);
      },
      contains: (c) => classes.has(c),
    },
    addEventListener: () => {},
    setAttribute: (k, v) => attrs.set(k, String(v)),
    getAttribute: (k) => attrs.get(k) ?? null,
    append: (...nodes) => children.push(...nodes),
    replaceChildren: (...nodes) => {
      children.length = 0;
      children.push(...nodes);
    },
    querySelectorAll: () => [],
  };
}

function withFakeDocument(fn) {
  const prevDoc = globalThis.document;
  globalThis.document = {
    createElement: (tag) => makeFakeElement(tag),
  };
  try {
    return fn();
  } finally {
    if (prevDoc === undefined) delete globalThis.document;
    else globalThis.document = prevDoc;
  }
}

function makeMessages(count, prefix = 'msg') {
  const baseMs = 1_797_600_000_000;
  return Array.from({ length: count }, (_, idx) => ({
    id: `${prefix}-${idx + 1}`,
    threadId: `thr-${prefix}-${idx + 1}`,
    accountId: 'acc-1',
    from: { name: `Sender ${idx + 1}`, address: `s${idx + 1}@example.com` },
    to: [{ name: '', address: 'arroba.fortytwo@gmail.com' }],
    subject: `${prefix} subject ${idx + 1}`,
    snippet: `Snippet for ${prefix} ${idx + 1}`,
    dateMs: baseMs - idx * 60_000,
    unread: idx < 5,
    starred: false,
    hasAttachments: false,
    labels: [],
  }));
}

function baseState(messages, folder = 'Inbox') {
  return {
    accounts: [{ id: 'acc-1', displayName: 'arroba.fortytwo@gmail.com', email: 'arroba.fortytwo@gmail.com' }],
    messages,
    selectedFolder: folder,
    selectedAccountId: 'acc-1',
    unifiedInbox: false,
    selectedMessage: null,
    selectedThreadId: null,
    selectedIds: new Set(),
    sortBy: 'date',
    sortDir: 'desc',
    quickFilter: 'all',
    preferences: { messageListDensity: 'comfortable' },
    uiPrefs: { threadedView: true, dateFormat: 'contextual' },
    searchFilters: { rawQuery: '', includeServer: false },
  };
}

test('Mail 0.1.4: message-list renders first 25 rows synchronously and hydrates remaining rows via scheduled frames', () => {
  assert.equal(
    messageListMod.INITIAL_VISIBLE_ROWS,
    25,
    'INITIAL_VISIBLE_ROWS must be exported as 25 for two-stage first paint',
  );

  const scheduled = new Map();
  let nextId = 1;
  const cancelled = [];

  withFakeDocument(() => {
    const listEl = makeFakeElement('ul');
    const statusEl = makeFakeElement('span');
    const view = messageListMod.createMessageListView({
      listEl,
      statusEl,
      callbacks: {
        onOpenMessage: () => {},
        onToggleSelect: () => {},
        onToggleStar: () => {},
      },
      scheduleFrame: (cb) => {
        const id = nextId++;
        scheduled.set(id, cb);
        return id;
      },
      cancelFrame: (id) => {
        cancelled.push(id);
        scheduled.delete(id);
      },
    });

    const inbox115 = makeMessages(115, 'inbox');
    view.render(baseState(inbox115, 'Inbox'));

    // Stage 1: immediate first paint renders only the first 25 visible rows while header shows full count.
    assert.equal(listEl.children.length, 25, 'Stage 1 must build only first 25 rows synchronously');
    assert.match(statusEl.textContent, /115 conversations/);
    assert.equal(scheduled.size, 1, 'Stage 2 hydration frame must be queued');

    // Drain scheduled frames until all 115 rows are hydrated in exact order.
    let frames = 0;
    while (scheduled.size > 0 && frames < 10) {
      const [[id, cb]] = scheduled.entries();
      scheduled.delete(id);
      frames += 1;
      cb();
    }
    assert.equal(listEl.children.length, 115, 'Stage 2 must hydrate all 115 rows');
    assert.equal(listEl.children[0].dataset.messageId, 'inbox-1');
    assert.equal(listEl.children[24].dataset.messageId, 'inbox-25');
    assert.equal(listEl.children[25].dataset.messageId, 'inbox-26');
    assert.equal(listEl.children[114].dataset.messageId, 'inbox-115');
    assert.ok(frames >= 1 && frames <= 5, `expected bounded hydration chunks, got ${frames}`);

    // Small folder (e.g. Drafts with 4 rows) renders synchronously with zero scheduled frames.
    const drafts4 = makeMessages(4, 'draft');
    view.render(baseState(drafts4, 'Drafts'));
    assert.equal(listEl.children.length, 4);
    assert.equal(scheduled.size, 0, 'lists <= 25 rows must not schedule hydration frames');
  });
});

test('Mail 0.1.4: switching folder or clearSelectionUi cancels stale Stage 2 inbox hydration', () => {
  const scheduled = new Map();
  let nextId = 1;
  const cancelled = [];

  withFakeDocument(() => {
    const listEl = makeFakeElement('ul');
    const view = messageListMod.createMessageListView({
      listEl,
      statusEl: makeFakeElement('span'),
      bulkToolbarEl: makeFakeElement('div'),
      bulkSelectAllEl: makeFakeElement('input'),
      callbacks: {
        onOpenMessage: () => {},
        onToggleSelect: () => {},
        onToggleStar: () => {},
      },
      scheduleFrame: (cb) => {
        const id = nextId++;
        scheduled.set(id, cb);
        return id;
      },
      cancelFrame: (id) => {
        cancelled.push(id);
        scheduled.delete(id);
      },
    });

    view.render(baseState(makeMessages(115, 'inbox'), 'Inbox'));
    assert.equal(listEl.children.length, 25);
    assert.equal(scheduled.size, 1);
    const [[staleId, staleCb]] = scheduled.entries();

    // User taps Drafts: clearSelectionUi runs immediately before mail_search returns.
    view.clearSelectionUi();
    assert.ok(cancelled.includes(staleId), 'clearSelectionUi must cancel pending Stage 2 frame');

    // Drafts search returns 4 rows and renders.
    view.render(baseState(makeMessages(4, 'draft'), 'Drafts'));
    assert.equal(listEl.children.length, 4);

    // Even if the stale callback fires late, renderSeq guard prevents appending stale Inbox rows.
    staleCb();
    assert.equal(listEl.children.length, 4, 'stale Stage 2 callback must never append Inbox rows to Drafts');
    assert.ok(listEl.children.every((el) => el.dataset.messageId.startsWith('draft-')));
  });
});

test('Mail 0.1.4: pack-builtin-mail minifies UI JS, UI CSS, and worker runtime and bumps manifest/package to 0.1.4', () => {
  const packSrc = fs.readFileSync(path.join(REPO_ROOT, 'scripts/pack-builtin-mail.mjs'), 'utf8');
  const appJson = JSON.parse(fs.readFileSync(path.join(MAIL_ROOT, 'app.json'), 'utf8'));
  const pkgJson = JSON.parse(fs.readFileSync(path.join(MAIL_ROOT, 'package.json'), 'utf8'));

  assert.equal(appJson.version, '0.1.4', 'apps/mail/app.json version must be 0.1.4');
  assert.equal(pkgJson.version, '0.1.4', 'apps/mail/package.json version must be 0.1.4');
  assert.match(
    packSrc,
    /minify:\s*true/,
    'pack-builtin-mail.mjs must enable esbuild minify: true',
  );
  assert.match(
    packSrc,
    /legalComments:\s*['"]none['"]/,
    'pack-builtin-mail.mjs must strip legal comments for smaller bundles',
  );
  assert.match(
    packSrc,
    /loader:\s*['"]css['"]/,
    'pack-builtin-mail.mjs must minify Mail CSS via esbuild transform',
  );
  const minifyMatches = packSrc.match(/minify:\s*true/g) ?? [];
  assert.ok(
    minifyMatches.length >= 2,
    `expected minify: true for UI JS and UI CSS (found ${minifyMatches.length})`,
  );
  assert.match(
    packSrc,
    /minifyWhitespace:\s*true/,
    'pack-builtin-mail.mjs must enable minifyWhitespace: true for worker runtime without slowing V8 preparse',
  );
});
