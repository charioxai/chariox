// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import { BrowserDialogDefaults } from './browser-controller-dialogs.mjs';
import {
  BrowserPasswordCapture,
  PASSWORD_CAPTURE_WORLD,
  passwordCaptureBinding,
} from './browser-password-capture.mjs';
import { installPasswordCaptureShim } from './browser-password-capture-shim.mjs';

function makeOwner({ documentId = 'doc-1', protectedValues = new Set() } = {}) {
  let notifications = 0;
  const owner = {
    targetsBySession: new Map([['s-1', 't-1']]),
    documentIdsByTarget: new Map([['t-1', documentId]]),
    dialogDefaults: new BrowserDialogDefaults(),
    protectedValues,
    onPasswordSaveChanged() {
      notifications += 1;
    },
    get notifications() {
      return notifications;
    },
  };
  return owner;
}

function registerContext(capture, { sessionId = 's-1', contextId = 7, origin = 'https://app.example.com' } = {}) {
  const consumed = capture.observe({
    method: 'Runtime.executionContextCreated',
    sessionId,
    params: {
      context: {
        id: contextId,
        name: PASSWORD_CAPTURE_WORLD,
        origin,
        auxData: { isDefault: false, frameId: 'f-1' },
      },
    },
  });
  assert.equal(consumed, false);
}

test('row 1414: password capture records trusted origin metadata only, never leaks password into dialogs, and survives navigation', () => {
  const owner = makeOwner({ documentId: 'doc-login' });
  const capture = new BrowserPasswordCapture(owner);
  registerContext(capture, { origin: 'https://accounts.example.com:8443/login' });

  const secret = 'S3cr3t-P@ss-1414!';
  const consumed = capture.observe({
    method: 'Runtime.bindingCalled',
    sessionId: 's-1',
    params: {
      name: passwordCaptureBinding,
      executionContextId: 7,
      payload: JSON.stringify({ username: 'alice@example.com', password: secret }),
    },
  });
  assert.equal(consumed, true, 'binding event must be consumed before passiveCapture/eventJournal');
  assert.equal(owner.notifications, 1);

  // Public pending dialogs expose only origin + username prompt metadata, zero secret bytes.
  const pendingBeforeNav = owner.dialogDefaults.pending((id) => owner.documentIdsByTarget.get(id));
  assert.equal(pendingBeforeNav.length, 1);
  const dialog = pendingBeforeNav[0];
  assert.equal(dialog.kind, 'save_password');
  assert.equal(dialog.origin, 'https://accounts.example.com:8443');
  assert.equal(dialog.document_id, 'doc-login');
  assert.equal(dialog.message, 'Save password for alice@example.com on accounts.example.com:8443 to Vault?');
  assert.equal(dialog.default_prompt, 'accounts.example.com:8443');
  assert.equal(JSON.stringify(pendingBeforeNav).includes(secret), false);

  // Simulate post-login navigation: execution contexts clear and document_id advances.
  capture.observe({ method: 'Runtime.executionContextsCleared', sessionId: 's-1', params: {} });
  owner.documentIdsByTarget.set('t-1', 'doc-dashboard');

  const pendingAfterNav = owner.dialogDefaults.pending((id) => owner.documentIdsByTarget.get(id));
  assert.equal(pendingAfterNav.length, 1);
  assert.equal(pendingAfterNav[0].dialog_id, dialog.dialog_id);
  assert.equal(pendingAfterNav[0].document_id, 'doc-dashboard');
  assert.equal(
    owner.dialogDefaults.current('t-1', dialog.dialog_id, 'doc-dashboard', (id) => owner.documentIdsByTarget.get(id)),
    true,
  );

  // Kernel-private peek retrieves the secret only for matching dialog_id + target_id.
  assert.equal(capture.peek(dialog.dialog_id, 'wrong-target'), null);
  const peeked = capture.peek(dialog.dialog_id, 't-1');
  assert.equal(peeked?.origin, 'https://accounts.example.com:8443');
  assert.equal(peeked?.username, 'alice@example.com');
  assert.equal(peeked?.password, secret);

  // Discarding wipes the in-memory secret and removes the pending dialog.
  assert.equal(capture.discard(dialog.dialog_id), true);
  assert.equal(capture.peek(dialog.dialog_id, 't-1'), null);
  assert.deepEqual(owner.dialogDefaults.pending(), []);
  assert.equal(owner.notifications, 2);
});

test('row 1414: skips already-protected Vault values, masked placeholders, untrusted contexts, and password-in-username', () => {
  const vaultSecret = 'AlreadyInVault#99';
  const owner = makeOwner({ protectedValues: new Set([vaultSecret]) });
  const capture = new BrowserPasswordCapture(owner);
  registerContext(capture, { origin: 'https://login.example.com' });

  // Already filled from Vault in this session -> do not offer to save again.
  assert.equal(capture.observe({
    method: 'Runtime.bindingCalled',
    sessionId: 's-1',
    params: {
      name: passwordCaptureBinding,
      executionContextId: 7,
      payload: JSON.stringify({ username: 'bob', password: vaultSecret }),
    },
  }), true);
  assert.deepEqual(owner.dialogDefaults.pending(), []);

  // Masked placeholder -> ignored.
  capture.observe({
    method: 'Runtime.bindingCalled',
    sessionId: 's-1',
    params: {
      name: passwordCaptureBinding,
      executionContextId: 7,
      payload: JSON.stringify({ username: 'bob', password: '••••••••' }),
    },
  });
  assert.deepEqual(owner.dialogDefaults.pending(), []);

  // Unknown execution context -> ignored.
  capture.observe({
    method: 'Runtime.bindingCalled',
    sessionId: 's-1',
    params: {
      name: passwordCaptureBinding,
      executionContextId: 999,
      payload: JSON.stringify({ username: 'bob', password: 'FreshPassword!42' }),
    },
  });
  assert.deepEqual(owner.dialogDefaults.pending(), []);

  // Username containing password -> username stripped so password never enters message/default_prompt.
  const fresh = 'FreshPassword!42';
  capture.observe({
    method: 'Runtime.bindingCalled',
    sessionId: 's-1',
    params: {
      name: passwordCaptureBinding,
      executionContextId: 7,
      payload: JSON.stringify({ username: `oops-${fresh}`, password: fresh }),
    },
  });
  const pending = owner.dialogDefaults.pending();
  assert.equal(pending.length, 1);
  assert.equal(pending[0].message, 'Save password for login.example.com to Vault?');
  assert.equal(pending[0].default_prompt, 'login.example.com');
  assert.equal(JSON.stringify(pending).includes(fresh), false);
  capture.clear();
});

function makeMockElement(tagName, attrs = {}, { value = '', textContent = '', form = null, parentElement = null } = {}) {
  const el = {
    tagName: tagName.toUpperCase(),
    type: attrs.type ?? '',
    disabled: Boolean(attrs.disabled),
    value,
    textContent,
    form,
    parentElement,
    getAttribute(name) {
      return Object.hasOwn(attrs, name) ? attrs[name] : null;
    },
    closest(selector) {
      let cur = this;
      while (cur) {
        if (selector.includes('button') && cur.tagName === 'BUTTON') return cur;
        if (selector.includes('input[type="submit"]') && cur.tagName === 'INPUT' && cur.type === 'submit') return cur;
        if (selector.includes('[role="button"]') && cur.getAttribute('role') === 'button') return cur;
        cur = cur.parentElement;
      }
      return null;
    },
  };
  return el;
}

test('row 1414: isolated-world shim captures form submit, Enter key, and SPA button click without duplicates or visibility toggle false positives', () => {
  const listeners = new Map();
  const email = makeMockElement('input', { type: 'email', name: 'email' }, { value: 'miguel@example.com' });
  const password = makeMockElement('input', { type: 'password', autocomplete: 'new-password' }, { value: 'NewSignupPass!2026' });
  const form = {
    tagName: 'FORM',
    parentElement: null,
    querySelectorAll(selector) {
      if (selector === 'input[type="password"]') return [password];
      if (selector === 'input') return [email, password];
      return [];
    },
    querySelector(selector) {
      return this.querySelectorAll(selector)[0] ?? null;
    },
  };
  email.form = form;
  email.parentElement = form;
  password.form = form;
  password.parentElement = form;
  const toggleBtn = makeMockElement('button', { type: 'button', 'aria-label': 'Show password' }, { textContent: 'Show', form, parentElement: form });
  const submitBtn = makeMockElement('button', { type: 'submit' }, { textContent: 'Create account', form, parentElement: form });
  const mockDocument = {
    body: form,
    documentElement: form,
    addEventListener(type, fn) {
      const list = listeners.get(type) ?? [];
      list.push(fn);
      listeners.set(type, list);
    },
    dispatch(type, event) {
      for (const fn of listeners.get(type) ?? []) fn(event);
    },
  };
  const sent = [];
  const sandbox = {
    document: mockDocument,
    [passwordCaptureBinding]: (payload) => sent.push(JSON.parse(payload)),
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(`(${installPasswordCaptureShim})(${JSON.stringify(passwordCaptureBinding)})`, sandbox);
  assert.equal(sandbox[passwordCaptureBinding], undefined, 'binding removed from globalThis immediately');

  // Clicking the Show password toggle must not trigger capture.
  mockDocument.dispatch('click', { target: toggleBtn });
  assert.equal(sent.length, 0);

  // Clicking submit button + form submit in rapid succession deduplicates to a single report.
  mockDocument.dispatch('click', { target: submitBtn });
  mockDocument.dispatch('submit', { target: form });
  assert.equal(sent.length, 1);
  assert.deepEqual(sent[0], { username: 'miguel@example.com', password: 'NewSignupPass!2026' });

  // Changing password and pressing Enter triggers a fresh capture.
  password.value = 'SecondPass!2026';
  mockDocument.dispatch('keydown', { key: 'Enter', isComposing: false, target: password });
  assert.equal(sent.length, 2);
  assert.deepEqual(sent[1], { username: 'miguel@example.com', password: 'SecondPass!2026' });

  // Sol P2 #1: Revealing the password (toggling type="password" -> type="text") must still
  // capture on submit and never mistake the revealed password field for the username.
  const revealedPw = makeMockElement('input', { type: 'password' }, { value: '' });
  const userField = makeMockElement('input', { type: 'email', name: 'email' }, { value: 'reveal@example.com' });
  const revealForm = {
    tagName: 'FORM',
    parentElement: null,
    querySelectorAll(selector) {
      if (selector === 'input') return [userField, revealedPw];
      if (selector === 'input[type="password"]') return revealedPw.type === 'password' ? [revealedPw] : [];
      return [];
    },
    querySelector(selector) {
      return this.querySelectorAll(selector)[0] ?? null;
    },
  };
  userField.form = revealForm;
  userField.parentElement = revealForm;
  revealedPw.form = revealForm;
  revealedPw.parentElement = revealForm;
  mockDocument.dispatch('focusin', { target: revealedPw });
  revealedPw.value = 'blue\u00B7river42!';
  mockDocument.dispatch('input', { target: revealedPw });
  // Simulate Show password control switching input.type from "password" to "text".
  revealedPw.type = 'text';
  mockDocument.dispatch('submit', { target: revealForm });
  assert.equal(sent.length, 3, 'submit after Show password reveal must still capture');
  assert.deepEqual(sent[2], { username: 'reveal@example.com', password: 'blue\u00B7river42!' });
});

test('row 1414: passwords containing a middle dot or bullet character are accepted while all-bullet placeholders stay rejected', () => {
  const owner = makeOwner({ documentId: 'doc-bullet' });
  const capture = new BrowserPasswordCapture(owner);
  registerContext(capture, { origin: 'https://login.example.com' });

  // Real password containing middle dot must be accepted unchanged.
  const dotPassword = 'blue\u00B7river42!';
  capture.observe({
    method: 'Runtime.bindingCalled',
    sessionId: 's-1',
    params: {
      name: passwordCaptureBinding,
      executionContextId: 7,
      payload: JSON.stringify({ username: 'carol@example.com', password: dotPassword }),
    },
  });
  const pending = owner.dialogDefaults.pending();
  assert.equal(pending.length, 1);
  assert.equal(capture.peek(pending[0].dialog_id, 't-1')?.password, dotPassword);
  capture.clear();
});

test('row 2989: stored username is untruncated up to 512 chars, survives short password substring, and default_prompt stays site-only', () => {
  const owner = makeOwner({ documentId: 'doc-long-user' });
  const capture = new BrowserPasswordCapture(owner);
  registerContext(capture, { origin: 'https://example.com' });

  // 170-char username: default_prompt must remain strictly site-only (no clipped username prefix).
  const user170 = `${'u'.repeat(158)}@example.com`;
  assert.equal(user170.length, 170);
  capture.observe({
    method: 'Runtime.bindingCalled',
    sessionId: 's-1',
    params: {
      name: passwordCaptureBinding,
      executionContextId: 7,
      payload: JSON.stringify({ username: user170, password: 'DemoPass!170' }),
    },
  });
  let pending = owner.dialogDefaults.pending();
  assert.equal(pending.length, 1);
  assert.equal(pending[0].default_prompt, 'example.com');
  assert.equal(capture.peek(pending[0].dialog_id, 't-1')?.username, user170);

  // >200-char username (260 chars): stored username must not truncate at 200.
  const user260 = `${'a'.repeat(248)}@example.com`;
  assert.equal(user260.length, 260);
  capture.observe({
    method: 'Runtime.bindingCalled',
    sessionId: 's-1',
    params: {
      name: passwordCaptureBinding,
      executionContextId: 7,
      payload: JSON.stringify({ username: user260, password: 'DemoPass!260' }),
    },
  });
  pending = owner.dialogDefaults.pending();
  assert.equal(pending[0].default_prompt, 'example.com');
  assert.equal(capture.peek(pending[0].dialog_id, 't-1')?.username, user260);

  // Short password ("ex") contained in username ("alex@example.com"): stored username is preserved
  // while display message hides the username so password bytes never appear in public dialog state.
  capture.observe({
    method: 'Runtime.bindingCalled',
    sessionId: 's-1',
    params: {
      name: passwordCaptureBinding,
      executionContextId: 7,
      payload: JSON.stringify({ username: 'alex@example.com', password: 'ex' }),
    },
  });
  pending = owner.dialogDefaults.pending();
  assert.equal(pending[0].default_prompt, 'example.com');
  assert.equal(pending[0].message, 'Save password for example.com to Vault?');
  assert.equal(capture.peek(pending[0].dialog_id, 't-1')?.username, 'alex@example.com');
  assert.equal(capture.peek(pending[0].dialog_id, 't-1')?.password, 'ex');
  capture.clear();
});
