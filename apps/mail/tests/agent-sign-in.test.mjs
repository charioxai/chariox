import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { loadUiActionsFromDisk, MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';

const ROOT = path.join(import.meta.dirname, '..');
const settled = () => new Promise((resolve) => setImmediate(resolve));

async function withMail(results, body) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-sign-in-'));
  try {
    const started = [];
    const tcp = {
      startSignIn: async (input) => {
        started.push(input);
        return { flowId: `flow-${started.length}` };
      },
      signInResult: async (flowId) => {
        assert.equal(flowId, `flow-${started.length}`);
        const next = results.shift();
        if (next instanceof Error) throw next;
        return next;
      },
    };
    let db = new MailDatabase(dir);
    const restart = () => {
      db.close();
      db = new MailDatabase(dir);
      const actions = new MailActions({ db, tcp });
      actions.resumeSignIns();
      return { actions, db };
    };
    await body({ actions: new MailActions({ db, tcp }), db, started, restart });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

test('an agent asks with the address alone; the account is saved with no window open', async () => {
  await withMail([{ status: 'waiting' }, { status: 'connected', bindingId: 'vb-1' }], async ({ actions, db, started }) => {
    assert.deepEqual(actions.mailSignInPreview({ email: 'alice@gmail.com' }).rows, [
      { label: 'Address', value: 'alice@gmail.com' },
      { label: 'Mail servers', value: 'imap.gmail.com and smtp.gmail.com' },
      { label: 'Next', value: "Google's own page opens, and you sign in there." },
    ]);
    const answer = await actions.mailSignIn({ email: 'alice@gmail.com' });
    assert.equal(answer.status, 'waiting_for_person');
    assert.deepEqual(started, [{ signIn: 'google', account: 'alice', email: 'alice@gmail.com' }]);
    await settled();
    assert.deepEqual(actions.mailSignInStatus().signIns, [
      { email: 'alice@gmail.com', status: 'connected', errorCode: null },
    ]);
    const [account] = db.listAccounts();
    assert.equal(account.vaultBindingId, 'vb-1');
    assert.equal(account.authKind, 'oauth2');
    assert.equal(account.imap.host, 'imap.gmail.com');
    assert.equal(account.smtp.username, 'alice@gmail.com');
  });
});

test('a second address with the same name gets an account of its own; signing in again keeps the first', async () => {
  const connected = (bindingId) => ({ status: 'connected', bindingId });
  await withMail([connected('vb-1'), connected('vb-2'), connected('vb-3')], async ({ actions, db, started }) => {
    await actions.mailSignIn({ email: 'alice@gmail.com' });
    await settled();
    await actions.mailSignIn({ email: 'alice@example.org', provider: 'google' });
    await settled();
    assert.equal(
      actions.mailSignInPreview({ email: 'Alice@gmail.com' }).rows[2].value,
      "Google's own page opens, and you sign in there. Mail already has this address; this renews its sign-in.",
    );
    await actions.mailSignIn({ email: 'Alice@gmail.com' });
    await settled();
    assert.deepEqual(started.map((input) => input.account), ['alice', 'alice-example-org', 'alice']);
    assert.deepEqual(db.listAccounts().map((account) => account.vaultBindingId).sort(), ['vb-2', 'vb-3']);
  });
});

test('a refused or lost sign-in saves nothing and says so', async () => {
  const gone = Object.assign(new Error('No such sign-in.'), { code: 'NOT_FOUND' });
  for (const [result, errorCode] of [
    [{ status: 'failed', errorCode: 'cancelled' }, 'cancelled'],
    [gone, 'lost'],
  ]) {
    await withMail([result], async ({ actions, db }) => {
      await actions.mailSignIn({ email: 'alice@gmail.com' });
      await settled();
      assert.deepEqual(actions.mailSignInStatus().signIns, [
        { email: 'alice@gmail.com', status: 'failed', errorCode, next: 'This sign-in ended. Start again with mail_sign_in.' },
      ]);
      assert.deepEqual(db.listAccounts(), []);
    });
  }
});

test('a sign-in under way when Mail restarts still ends: connected, or ended with what to do next', async () => {
  const underWay = () => new Promise(() => {});
  const gone = Object.assign(new Error('No such sign-in.'), { code: 'NOT_FOUND' });
  for (const [after, expected, accounts] of [
    [{ status: 'connected', bindingId: 'vb-1' }, { status: 'connected', errorCode: null }, ['vb-1']],
    [gone, { status: 'failed', errorCode: 'lost', next: 'This sign-in ended. Start again with mail_sign_in.' }, []],
  ]) {
    await withMail([underWay(), after], async ({ actions, restart }) => {
      await actions.mailSignIn({ email: 'alice@gmail.com' });
      const again = restart();
      await settled();
      assert.deepEqual(again.actions.mailSignInStatus().signIns, [{ email: 'alice@gmail.com', ...expected }]);
      assert.deepEqual(again.db.listAccounts().map((account) => account.vaultBindingId), accounts);
      // It has ended: another restart asks nothing more and tells the same.
      const third = restart();
      assert.deepEqual(third.actions.mailSignInStatus().signIns, [{ email: 'alice@gmail.com', ...expected }]);
    });
  }
});

test('an address Mail cannot place needs a provider, and nothing starts without one', async () => {
  await withMail([], async ({ actions, started }) => {
    for (const [input, code] of [
      [{ email: 'alice' }, 'INVALID_INPUT'],
      [{ email: 'alice@example.org' }, 'PROVIDER_UNKNOWN'],
      [{ email: 'alice@example.org', provider: 'toString' }, 'PROVIDER_UNKNOWN'],
    ]) {
      assert.throws(() => actions.mailSignInPreview(input), (err) => err.code === code);
      await assert.rejects(actions.mailSignIn(input), (err) => err.code === code);
    }
    assert.deepEqual(started, []);
  });
});

test('only the person confirms it, and the input holds no server, right or password', () => {
  const action = loadUiActionsFromDisk(ROOT).find((entry) => entry.name === 'mail_sign_in');
  const tool = JSON.parse(fs.readFileSync(path.join(ROOT, 'schemas/tools.json'), 'utf8')).tools.find(
    (entry) => entry.name === 'mail_sign_in',
  );
  assert.equal(action.effect, 'person_confirmed');
  assert.equal(action.confirmationView, 'mail_sign_in_preview');
  assert.deepEqual(action.inputSchema, tool.inputSchema);
  assert.deepEqual(Object.keys(action.inputSchema.properties), ['email', 'provider']);
});
