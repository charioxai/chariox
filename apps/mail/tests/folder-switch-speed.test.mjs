import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import * as messageListMod from '../ui/components/message-list.mjs';

const MAIL_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function fakeEl(tag = 'div') {
  const classes = new Set();
  const attrs = new Map();
  const children = [];
  return {
    tagName: tag.toUpperCase(),
    value: '',
    textContent: '',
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

test('Mail 0.1.3: folder switch skips stale messageList/reader re-render before refreshMessages completes', async () => {
  assert.equal(
    typeof messageListMod.applyFolderSwitch,
    'function',
    'applyFolderSwitch helper must be exported from ui/components/message-list.mjs',
  );

  const calls = [];
  let resolveSearch;
  const searchDone = new Promise((r) => { resolveSearch = r; });

  const state = {
    unifiedInbox: true,
    selectedAccountId: null,
    selectedFolder: 'inbox',
    selectedIds: new Set(['msg-1', 'msg-2']),
    messages: Array.from({ length: 115 }, (_, i) => ({ id: `msg-${i + 1}`, subject: `Inbox ${i + 1}` })),
  };

  const rail = {
    render: (s) => calls.push(`rail.render:${s.selectedFolder}`),
  };
  const messageList = {
    clearSelectionUi: () => calls.push('messageList.clearSelectionUi'),
    render: (s) => calls.push(`messageList.render:${s.selectedFolder}:${s.messages.length}`),
  };
  const reader = {
    render: () => calls.push('reader.render'),
  };

  const refreshMessages = async () => {
    calls.push(`refreshMessages:start:${state.selectedFolder}`);
    await searchDone;
    state.messages = [{ id: 'draft-1', draftId: 'draft-1', isLocalDraft: true, subject: 'Demo check' }];
    messageList.render(state);
  };

  const pending = messageListMod.applyFolderSwitch({
    state,
    folderKey: '[Gmail]/Drafts',
    accountId: 'acc-1',
    setMobilePane: (pane) => calls.push(`pane:${pane}`),
    closeDrawer: () => calls.push('closeDrawer'),
    rail,
    messageList,
    refreshMessages,
  });

  // Synchronously before mail_search returns: rail highlights Drafts and bulk selection UI clears,
  // but stale 115-row INBOX messageList.render and reader.render MUST NOT run.
  assert.equal(state.selectedFolder, '[Gmail]/Drafts');
  assert.equal(state.selectedAccountId, 'acc-1');
  assert.equal(state.unifiedInbox, false);
  assert.equal(state.selectedIds.size, 0);
  assert.deepEqual(calls, [
    'pane:list',
    'closeDrawer',
    'rail.render:[Gmail]/Drafts',
    'messageList.clearSelectionUi',
    'refreshMessages:start:[Gmail]/Drafts',
  ]);
  assert.ok(!calls.some((c) => c.startsWith('messageList.render')), 'must not re-render stale inbox rows before search');
  assert.ok(!calls.includes('reader.render'), 'must not redundantly re-render reader on folder switch');

  resolveSearch();
  await pending;
  assert.equal(calls.filter((c) => c.startsWith('messageList.render')).length, 1);
  assert.equal(calls.at(-1), 'messageList.render:[Gmail]/Drafts:1');
});

test('Mail 0.1.3: createMessageListView.clearSelectionUi hides bulk toolbar without touching list rows', () => {
  const bulkToolbarEl = fakeEl('div');
  const bulkSelectAllEl = fakeEl('input');
  bulkSelectAllEl.checked = true;
  const listEl = fakeEl('ul');
  const existingRow = fakeEl('li');
  listEl.children.push(existingRow);

  const view = messageListMod.createMessageListView({
    bulkToolbarEl,
    bulkCountEl: fakeEl('span'),
    bulkSelectAllEl,
    listEl,
    statusEl: fakeEl('span'),
    callbacks: {},
  });

  assert.equal(typeof view.clearSelectionUi, 'function', 'messageList must expose clearSelectionUi()');
  view.clearSelectionUi();
  assert.equal(bulkToolbarEl.classList.contains('hidden'), true, 'bulk toolbar must hide immediately');
  assert.equal(bulkSelectAllEl.checked, false, 'select-all checkbox must reset');
  assert.equal(listEl.children.length, 1, 'existing list DOM must not be torn down/rebuilt');
  assert.equal(listEl.children[0], existingRow);
});

test('Mail 0.1.3+: ui/app.mjs routes folder/account switches through applyFolderSwitch with bumped manifest/package version', () => {
  const appSrc = fs.readFileSync(path.join(MAIL_ROOT, 'ui/app.mjs'), 'utf8');
  const appJson = JSON.parse(fs.readFileSync(path.join(MAIL_ROOT, 'app.json'), 'utf8'));
  const pkgJson = JSON.parse(fs.readFileSync(path.join(MAIL_ROOT, 'package.json'), 'utf8'));

  assert.equal(appJson.version, pkgJson.version, 'apps/mail/app.json and package.json versions must match');
  assert.notEqual(appJson.version, '0.1.2', 'version must be bumped past 0.1.2');

  const onSelectFolderBlock = appSrc.match(/onSelectFolder\([^)]*\)\s*\{[\s\S]*?\n\s*\},/);
  assert.ok(onSelectFolderBlock, 'onSelectFolder block must exist in ui/app.mjs');
  assert.ok(
    !onSelectFolderBlock[0].includes('renderAll('),
    'onSelectFolder must not call renderAll() before refreshMessages()',
  );
  assert.ok(
    onSelectFolderBlock[0].includes('applyFolderSwitch('),
    'onSelectFolder must use applyFolderSwitch()',
  );
});
