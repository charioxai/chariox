import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { loadUiActionsFromDisk, MailActions } from '../runtime/actions.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { MailSyncEngine } from '../runtime/sync-engine.mjs';
import { accountTrouble } from '../ui/components/utils.mjs';

const ROOT = path.join(import.meta.dirname, '..');
const settled = () => new Promise((resolve) => setTimeout(resolve, 20));

/** The real fetching with a stand-in mail server: `connect` is what it answers a login. */
function fetching(db, connect) {
  const engine = new MailSyncEngine({
    db,
    createImapClient: () => ({
      usable: false,
      connect,
      // An empty mailbox.
      list: async () => [{ path: 'INBOX', specialUse: '\\Inbox', flags: new Set() }],
      getMailboxLock: async () => ({ release: () => {} }),
      mailbox: { uidValidity: 1, uidNext: 1, exists: 0, highestModseq: '1' },
      search: async () => [],
      fetch: async function* () {},
      logout: async () => {},
      close: () => {},
    }),
  });
  engine.startIdle = () => {};
  engine.startPeriodicPoll = () => {};
  return engine;
}

async function withMail(results, body, connect = async () => {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-sign-in-'));
  try {
    const started = [];
    const tcp = {
      startSignIn: async (input) => {
        started.push(input);
        return { flowId: `flow-${started.length}` };
      },
      signInResult: async (flowId) => {
        if (typeof results === 'function') return results(flowId);
        assert.equal(flowId, `flow-${started.length}`);
        const next = results.shift();
        if (next instanceof Error) throw next;
        return next;
      },
    };
    let db = new MailDatabase(dir);
    const mail = () => new MailActions({ db, tcp, sync: fetching(db, connect) });
    const restart = () => {
      db.close();
      db = new MailDatabase(dir);
      const actions = mail();
      actions.resumeSignIns();
      return { actions, db };
    };
    await body({ actions: mail(), db, started, restart });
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

test('sign-ins under way at the same time never share an account name', async () => {
  const ends = new Map();
  const result = (flowId) => new Promise((resolve) => ends.set(flowId, resolve));
  await withMail(result, async ({ actions, db, started }) => {
    // Asked at once, so the second starts before the first is even written down.
    const asked = ['alice@gmail.com', 'alice@outlook.com', 'alice@yahoo.com'].map((email) => actions.mailSignIn({ email }));
    await Promise.all(asked);
    await actions.mailSignIn({ email: 'Alice@Gmail.com' });
    assert.deepEqual(started.map(({ account }) => account), ['alice', 'alice-outlook-com', 'alice-yahoo-com', 'alice']);
    for (const [flowId, end] of ends) if (flowId !== 'flow-1') end({ status: 'connected', bindingId: `vb-${flowId}` });
    await settled();
    assert.deepEqual(db.listAccounts().map(({ email, vaultAccountLabel }) => [email.toLowerCase(), vaultAccountLabel]).sort(), [
      ['alice@gmail.com', 'alice'],
      ['alice@outlook.com', 'alice-outlook-com'],
      ['alice@yahoo.com', 'alice-yahoo-com'],
    ]);
    ends.get('flow-1')({ status: 'expired' });
    await settled();
  });
});

test('a long address whose own name is taken too still gets a free one, and a failed start frees it', async () => {
  const waiting = () => new Promise(() => {});
  const long = (end) => `a-very-long-name-of-a-person-here-${end}@gmail.com`;
  await withMail(waiting, async ({ actions, started }) => {
    for (const end of ['one', 'two', 'three']) await actions.mailSignIn({ email: long(end) });
    const names = started.map(({ account }) => account);
    assert.equal(new Set(names).size, 3, names.join(', '));
    assert.ok(names.every((name) => name.length <= 32), names.join(', '));
    const start = actions.tcp.startSignIn;
    actions.tcp.startSignIn = async () => { throw new Error('refused'); };
    await assert.rejects(actions.mailSignIn({ email: 'bob@gmail.com' }));
    actions.tcp.startSignIn = start;
    await actions.mailSignIn({ email: 'bob@outlook.com' });
    assert.equal(started.at(-1).account, 'bob');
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

const SIGNED_IN = { status: 'connected', bindingId: 'vb-1' };
const failing = (code, message = code) => async () => {
  throw Object.assign(new Error(message), { code });
};

test('a mail server Mail cannot reach: the agent and the person both read which one', async () => {
  for (const code of ['CONNECT_FAILED', 'DNS_ERROR', 'DNS_TIMEOUT', 'ECONNREFUSED', 'ETIMEDOUT', 'ENOTFOUND']) {
    let connect = failing(code);
    await withMail([SIGNED_IN], async ({ actions }) => {
      await actions.mailSignIn({ email: 'alice@gmail.com' });
      await settled();
      assert.deepEqual(actions.mailSignInStatus().signIns, [
        {
          email: 'alice@gmail.com',
          status: 'server_unreachable',
          errorCode: code,
          next: 'The sign-in worked, but Mail cannot reach imap.gmail.com. The person checks the server in Account settings; mail_sync tries again.',
        },
      ]);
      const [account] = actions.viewState().accounts;
      assert.deepEqual(accountTrouble(account), {
        text: 'Mail cannot reach imap.gmail.com for alice@gmail.com. Check the server in Account settings.',
        action: 'Account settings',
        opens: 'accounts',
      });
      // Reached again: connected, and nothing is left to say.
      connect = async () => {};
      await actions.mailSync({ accountId: 'alice' });
      assert.equal(actions.mailSignInStatus().signIns[0].status, 'connected');
      assert.equal(accountTrouble(actions.viewState().accounts[0]), null);
    }, () => connect());
  }
});

test('a sign-in the mail server refuses is not called expired, and leads to a new sign-in', async () => {
  await withMail([SIGNED_IN], async ({ actions }) => {
    await actions.mailSignIn({ email: 'alice@gmail.com' });
    await settled();
    assert.deepEqual(actions.mailSignInStatus().signIns, [
      {
        email: 'alice@gmail.com',
        status: 'server_refused',
        errorCode: 'sign_in_refused',
        next: 'imap.gmail.com refused the sign-in for alice@gmail.com. Start again with mail_sign_in; the person signs in with that address.',
      },
    ]);
    assert.deepEqual(accountTrouble(actions.viewState().accounts[0]), {
      text: 'imap.gmail.com did not accept the sign-in for alice@gmail.com. Sign in again with that address.',
      action: 'Sign in again',
      opens: 'setup',
    });
  }, failing('EAUTH', 'AUTHENTICATIONFAILED Invalid credentials'));
});

test('a sign-in that did expire still says so, and never "connected" before mail came', async () => {
  await withMail([SIGNED_IN], async ({ actions }) => {
    await actions.mailSignIn({ email: 'alice@gmail.com' });
    await settled();
    const [entry] = actions.mailSignInStatus().signIns;
    assert.equal(entry.status, 'mail_not_fetched');
    assert.equal(entry.errorCode, 'reauth_required');
    assert.match(accountTrouble(actions.viewState().accounts[0]).text, /The sign-in is no longer valid/);
  }, failing('reauth_required', 'invalid_grant'));
  await withMail([SIGNED_IN], async ({ actions }) => {
    await actions.mailSignIn({ email: 'alice@gmail.com' });
    await settled();
    assert.equal(actions.mailSignInStatus().signIns[0].status, 'fetching_mail');
  }, () => new Promise(() => {}));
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
