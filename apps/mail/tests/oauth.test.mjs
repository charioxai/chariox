import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import {
  OAUTH_PROVIDER_CONTRACTS,
  REGISTERED_MAIL_SETUP_CARDS,
  assertOnlyRegisteredCardTypes,
  classifyMailAuthError,
  mailSetupPlan,
} from '../runtime/oauth-setup.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { MailSyncEngine } from '../runtime/sync-engine.mjs';
import { MailActions } from '../runtime/actions.mjs';
import { ISPDB_PROVIDERS } from '../runtime/ispdb-snapshot.mjs';
import { discoverMailConfig } from '../runtime/autoconfig.mjs';

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

import {
  buildHostOAuthStartPayload,
  createSettingsController,
  describeOAuthErrorCode,
  normalizeAccountLabel,
} from '../ui/components/settings.mjs';

describe('Mail Settings Host OAuth UI payload and typed error guidance', () => {
  it('starts a sign-in with only its id, the account name and the address', () => {
    const input = { providerId: 'google', email: 'Alice.Test@gmail.com', vaultAccountLabel: 'Work Gmail!' };
    const mail = { sign_in: 'google', account: 'work-gmail', email: 'Alice.Test@gmail.com' };
    assert.deepEqual(buildHostOAuthStartPayload(input), mail);
    assert.deepEqual(buildHostOAuthStartPayload({ ...input, calendar: true }), {
      ...mail,
      sign_in: 'google-calendar',
    });
    assert.equal(normalizeAccountLabel('  My_Mail@Home  '), 'my-mail-home');
  });

  it('offers in app.json the sign-ins of each provider with its own servers and rights', () => {
    const { signIn } = JSON.parse(fs.readFileSync(path.join(import.meta.dirname, '../app.json'), 'utf8')).capabilities;
    const calendar = {
      google: [['https://www.googleapis.com/auth/calendar'], { host: 'www.googleapis.com', port: 443 }],
      microsoft: [['https://graph.microsoft.com/Calendars.ReadWrite'], { host: 'graph.microsoft.com', port: 443 }],
    };
    const server = ({ host, port, starttls }) => ({ host, port, ...(starttls ? { starttls } : {}) });
    const expected = Object.values(ISPDB_PROVIDERS)
      .filter(({ providerId }) => OAUTH_PROVIDER_CONTRACTS[providerId]?.scopes)
      .flatMap(({ providerId: provider, imap, smtp }) => {
        const scopes = [...OAUTH_PROVIDER_CONTRACTS[provider].scopes];
        const endpoints = [server(imap), server(smtp)];
        const mail = { id: provider, provider, credential: 'mail-account', scopes, endpoints };
        if (!calendar[provider]) return [mail];
        const [more, host] = calendar[provider];
        const id = `${provider}-calendar`;
        return [
          mail,
          { id, provider, credential: 'mail-calendar', scopes: [...scopes, ...more], endpoints: [...endpoints, host] },
        ];
      });
    assert.deepEqual(signIn, expected);
  });

  it('describes typed OAuth error codes without raw protocol dumps', () => {
    assert.match(describeOAuthErrorCode('cancelled', 'google'), /cancelled/i);
    assert.match(
      describeOAuthErrorCode('imap_disabled_by_tenant', 'microsoft'),
      /Microsoft organization does not let mail apps/i,
    );
    assert.match(
      describeOAuthErrorCode('redirect_rejected', 'yahoo'),
      /App Password/i,
    );
    assert.match(describeOAuthErrorCode('vault_locked', 'google'), /Vault is locked/i);
  });

  it('clears OAuth polling on close and surfaces mail_account_register errors after binding', async () => {
    let pollMode = 'awaiting';
    await withSettingsForm(
      async (method) => {
        if (method === 'chariox.oauth.status') {
          if (pollMode === 'awaiting') return { flow_id: 'oauth-flow-1', status: 'awaiting_callback' };
          return { flow_id: 'oauth-flow-1', status: 'completed', binding_status: 'bound', bound_account: { account: 'alice' } };
        }
        if (method === 'mail_account_register') throw new Error('SQLite disk full during register');
        return undefined;
      },
      async ({ controller, oauthBtn, intervals, setupPanel }) => {
        await oauthBtn.click();
        assert.equal(intervals.size, 1, 'OAuth start registers poll interval');

        // Closing the modal clears the active poll timer so it never leaks.
        controller.close();
        assert.equal(intervals.size, 0, 'close() clears active OAuth poll timer');

        // Re-start and verify mail_account_register failure surfaces in errBox instead of being swallowed.
        await oauthBtn.click();
        assert.equal(intervals.size, 1);
        pollMode = 'bound';
        const [pollFn] = [...intervals.values()];
        await pollFn();
        assert.equal(intervals.size, 0, 'bound outcome stops poll interval');
        const errNodes = walk(setupPanel, (n) => n.textContent.includes('SQLite disk full during register'));
        assert.equal(errNodes.length, 1, 'registerAccount error is rendered to the user');
      },
    );
  });

  it('stops a retried sign-in poll when the modal closes after an earlier attempt ended', async () => {
    let fail = true;
    await withSettingsForm(
      async (method) => {
        if (method === 'chariox.oauth.status') {
          return fail
            ? { flow_id: 'oauth-flow-1', status: 'failed', error_code: 'access_denied' }
            : { flow_id: 'oauth-flow-1', status: 'awaiting_callback' };
        }
        return undefined;
      },
      async ({ controller, oauthBtn, intervals }) => {
        await oauthBtn.click();
        await [...intervals.values()][0]();
        assert.equal(intervals.size, 0, 'a failed flow ends its poll');
        fail = false;
        await oauthBtn.click();
        assert.equal(intervals.size, 1, 'the retry polls again');
        controller.close();
        assert.equal(intervals.size, 0, 'close() stops the retry poll too');
      },
    );
  });

  it('cancels a flow whose start resolves after the modal closed and never starts polling', async () => {
    let releaseStart;
    await withSettingsForm(
      async (method) => {
        if (method === 'chariox.oauth.start') {
          await new Promise((resolve) => { releaseStart = resolve; });
          return { flow_id: 'oauth-late', status: 'awaiting_callback' };
        }
        return undefined;
      },
      async ({ controller, oauthBtn, intervals, calls }) => {
        const clicked = oauthBtn.click();
        await new Promise((resolve) => setImmediate(resolve));
        controller.close();
        releaseStart();
        await clicked;
        assert.equal(intervals.size, 0, 'no poll starts for a closed form');
        assert.deepEqual(
          calls.filter((c) => c.method === 'chariox.oauth.cancel').map((c) => c.input),
          [{ flow_id: 'oauth-late' }],
          'the late flow is cancelled',
        );
      },
    );
  });

  it('ends polling with guidance when the kernel no longer knows the flow or status keeps failing', async () => {
    for (const failure of [Object.assign(new Error('OAuth flow not found'), { code: 'NOT_FOUND' }), new Error('relay hiccup')]) {
      await withSettingsForm(
        async (method) => {
          if (method === 'chariox.oauth.status') throw failure;
          return undefined;
        },
        async ({ oauthBtn, intervals, setupPanel }) => {
          await oauthBtn.click();
          const pollFn = [...intervals.values()][0];
          for (let i = 0; i < 5 && intervals.size; i += 1) await pollFn();
          assert.equal(intervals.size, 0, `poll stops after ${failure.message}`);
          assert.equal(walk(setupPanel, (n) => n.textContent.includes('Lost track of the Google sign-in')).length, 1);
        },
      );
    }
  });

  // Row 1379: closing the sign-in tab makes the kernel end the flow as `cancelled`.
  it('a sign-in whose Browser tab was closed ends quietly: no pending line, no error, ready to retry', async () => {
    let status = { flow_id: 'oauth-flow-1', status: 'awaiting_callback' };
    await withSettingsForm(
      async (method) => (method === 'chariox.oauth.status' ? status : undefined),
      async ({ oauthBtn, intervals, setupPanel }) => {
        const statusEl = walk(setupPanel, (n) => n.className === 'setup-status')[0];
        const errEl = walk(setupPanel, (n) => n.className === 'setup-error')[0];
        const cancelBtn = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Cancel sign-in')[0];
        await oauthBtn.click();
        assert.match(statusEl.textContent, /^Finish signing in to Google/);
        assert.equal(cancelBtn.classList.contains('hidden'), false);

        status = { flow_id: 'oauth-flow-1', status: 'failed', error_code: 'cancelled' };
        await [...intervals.values()][0]();

        assert.equal(intervals.size, 0, 'the poll ends');
        assert.equal(statusEl.textContent, 'Sign-in was cancelled.');
        assert.equal(errEl.textContent, '', 'a cancel is no error');
        assert.equal(cancelBtn.classList.contains('hidden'), true, 'Cancel sign-in goes away');
        assert.equal(oauthBtn.disabled, false, 'Sign in with Google can be tapped again');
      },
    );
  });

  it('a sign-in whose tab was closed ends exactly as if Cancel sign-in was tapped', async () => {
    const endState = async (end) => {
      let status = { flow_id: 'oauth-flow-1', status: 'awaiting_callback' };
      let out;
      await withSettingsForm(
        async (method) => {
          if (method === 'chariox.oauth.status') return status;
          if (method === 'chariox.oauth.cancel') return { flow_id: 'oauth-flow-1', status: 'failed', error_code: 'cancelled' };
          return undefined;
        },
        async ({ oauthBtn, intervals, setupPanel, calls }) => {
          await oauthBtn.click();
          if (end === 'tab-closed') {
            status = { flow_id: 'oauth-flow-1', status: 'failed', error_code: 'cancelled' };
            await [...intervals.values()][0]();
          } else {
            await walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Cancel sign-in')[0].click();
          }
          out = {
            polling: intervals.size,
            status: walk(setupPanel, (n) => n.className === 'setup-status')[0].textContent,
            error: walk(setupPanel, (n) => n.className === 'setup-error')[0].textContent,
            cancelHidden: walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Cancel sign-in')[0].classList.contains('hidden'),
            signInEnabled: !oauthBtn.disabled,
            registered: calls.filter((c) => c.method === 'mail_account_register').length,
          };
        },
      );
      return out;
    };
    const closed = await endState('tab-closed');
    assert.deepEqual(closed, await endState('cancel-tapped'));
    assert.deepEqual(closed, { polling: 0, status: 'Sign-in was cancelled.', error: '', cancelHidden: true, signInEnabled: true, registered: 0 });
  });

  it('a failed sign-in no longer says to finish signing in', async () => {
    await withSettingsForm(
      async (method) =>
        method === 'chariox.oauth.status'
          ? { flow_id: 'oauth-flow-1', status: 'failed', error_code: 'access_denied' }
          : undefined,
      async ({ oauthBtn, intervals, setupPanel }) => {
        await oauthBtn.click();
        await [...intervals.values()][0]();
        const statusEl = walk(setupPanel, (n) => n.className === 'setup-status')[0];
        const errEl = walk(setupPanel, (n) => n.className === 'setup-error')[0];
        assert.doesNotMatch(statusEl.textContent, /Finish signing in/);
        assert.match(errEl.textContent, /could not be completed/);
      },
    );
  });

  it('clears stale OAuth status text on start failure, throw, binding denial/failure, and register error', async () => {
    // 1. chariox.oauth.start returns failed (e.g. client_not_configured)
    await withSettingsForm(
      async (method) => (method === 'chariox.oauth.start' ? { status: 'failed', error_code: 'client_not_configured' } : undefined),
      async ({ oauthBtn, setupPanel }) => {
        await oauthBtn.click();
        const statusEl = walk(setupPanel, (n) => n.className === 'setup-status')[0];
        const errEl = walk(setupPanel, (n) => n.className === 'setup-error')[0];
        assert.equal(statusEl.textContent, '', 'start failure clears Opening status text');
        assert.match(errEl.textContent, /not set up on this machine/);
      },
    );

    // 2. chariox.oauth.start throws
    await withSettingsForm(
      async (method) => {
        if (method === 'chariox.oauth.start') {
          const e = new Error('locked');
          e.code = 'vault_locked';
          throw e;
        }
        return undefined;
      },
      async ({ oauthBtn, setupPanel }) => {
        await oauthBtn.click();
        const statusEl = walk(setupPanel, (n) => n.className === 'setup-status')[0];
        const errEl = walk(setupPanel, (n) => n.className === 'setup-error')[0];
        assert.equal(statusEl.textContent, '', 'start throw clears Opening status text');
        assert.match(errEl.textContent, /Vault is locked/);
      },
    );

    // 3. binding_status === 'denied' after awaiting_approval
    for (const [bindingStatus, expectedErr] of [
      ['denied', /Account connection was cancelled/],
      ['failed', /connecting the account failed/],
    ]) {
      let poll = 0;
      await withSettingsForm(
        async (method) => {
          if (method === 'chariox.oauth.status') {
            poll += 1;
            return poll === 1
              ? { flow_id: 'oauth-flow-1', status: 'completed', binding_status: 'awaiting_approval' }
              : { flow_id: 'oauth-flow-1', status: 'completed', binding_status: bindingStatus };
          }
          return undefined;
        },
        async ({ oauthBtn, intervals, setupPanel }) => {
          await oauthBtn.click();
          const pollFn = [...intervals.values()][0];
          await pollFn();
          const statusEl = walk(setupPanel, (n) => n.className === 'setup-status')[0];
          const errEl = walk(setupPanel, (n) => n.className === 'setup-error')[0];
          assert.match(statusEl.textContent, /Approve connecting your account/);
          await pollFn();
          assert.equal(statusEl.textContent, '', `binding_status=${bindingStatus} clears stale approval status`);
          assert.match(errEl.textContent, expectedErr);
        },
      );
    }

    // 4. mail_account_register throws after bound
    await withSettingsForm(
      async (method) => {
        if (method === 'chariox.oauth.status') {
          return { flow_id: 'oauth-flow-1', status: 'completed', binding_status: 'bound', bound_account: { account: 'alice' } };
        }
        if (method === 'mail_account_register') throw new Error('disk full');
        return undefined;
      },
      async ({ oauthBtn, intervals, setupPanel }) => {
        await oauthBtn.click();
        await [...intervals.values()][0]();
        const statusEl = walk(setupPanel, (n) => n.className === 'setup-status')[0];
        const errEl = walk(setupPanel, (n) => n.className === 'setup-error')[0];
        assert.equal(statusEl.textContent, '', 'registerAccount error clears stale status text');
        assert.match(errEl.textContent, /disk full/);
      },
    );
  });

  it('a completed sign-in still connects the account', async () => {
    const changes = [];
    await withSettingsForm(
      async (method) => {
        if (method === 'chariox.oauth.status') {
          return { flow_id: 'oauth-flow-1', status: 'completed', binding_status: 'bound', bound_account: { account: 'alice', vault_binding_id: 'vb-1' } };
        }
        if (method === 'mail_account_register') return { accountId: 'alice' };
        return undefined;
      },
      async ({ oauthBtn, intervals, setupPanel, calls }) => {
        await oauthBtn.click();
        await [...intervals.values()][0]();
        assert.equal(intervals.size, 0);
        assert.equal(walk(setupPanel, (n) => n.className === 'setup-status')[0].textContent, 'Connecting alice@gmail.com…', 'the mail server has not answered yet');
        assert.equal(walk(setupPanel, (n) => n.className === 'setup-error')[0].textContent, '');
        assert.equal(calls.filter((c) => c.method === 'mail_account_register').length, 1);
      },
      { onAccountsChanged: (change) => changes.push(change) },
    );
    assert.equal(changes.length, 1);
  });

  it('describes the kernel callback timeout code', () => {
    assert.match(describeOAuthErrorCode('callback_timeout', 'google'), /Google took too long/);
  });
});

function makeEl(tag = 'div') {
  const classes = new Set();
  const listeners = new Map();
  const el = {
    tagName: tag.toUpperCase(),
    type: '',
    value: '',
    placeholder: '',
    disabled: false,
    open: false,
    textContent: '',
    innerHTML: '',
    className: '',
    dataset: {},
    style: {},
    children: [],
    classList: {
      add: (c) => classes.add(c),
      remove: (c) => classes.delete(c),
      toggle: (c, force) => (force === undefined ? (classes.has(c) ? classes.delete(c) : classes.add(c)) : force ? classes.add(c) : classes.delete(c)),
      contains: (c) => classes.has(c),
    },
    setAttribute() {},
    focus() {},
    append(...nodes) {
      for (const n of nodes) if (n) el.children.push(n);
    },
    replaceChildren(...nodes) {
      el.children = nodes.filter(Boolean);
    },
    querySelectorAll() {
      return [];
    },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    async click() {
      for (const fn of listeners.get('click') ?? []) await fn({ target: el });
    },
  };
  return el;
}

function walk(node, pred, out = []) {
  if (pred(node)) out.push(node);
  for (const c of node.children ?? []) walk(c, pred, out);
  return out;
}

// Opens the Settings setup form for a Gmail address with fake DOM timers; `backend`
// answers a call or returns undefined for the defaults below.
async function withSettingsForm(backend, body, callbacks = {}) {
  const origDocument = globalThis.document;
  const origSetInterval = globalThis.setInterval;
  const origClearInterval = globalThis.clearInterval;
  const intervals = new Map();
  let nextTimerId = 1;
  globalThis.document = { createElement: (tag) => makeEl(tag) };
  globalThis.setInterval = (fn) => {
    const id = nextTimerId++;
    intervals.set(id, fn);
    return id;
  };
  globalThis.clearInterval = (id) => {
    intervals.delete(id);
  };
  try {
    const calls = [];
    const setupPanel = makeEl('div');
    const accountsPanel = makeEl('div');
    const controller = createSettingsController({
      modalEl: makeEl('div'),
      tabsEl: makeEl('div'),
      panelsByTab: { setup: setupPanel, accounts: accountsPanel },
      closeBtnEl: makeEl('button'),
      callBackend: async (method, input) => {
        calls.push({ method, input });
        const answer = await backend(method, input);
        if (answer !== undefined) return answer;
        if (method === 'mail_setup_discover') {
          return {
            found: true,
            source: 'ispdb',
            providerId: 'google',
            oauth: { scopes: ['https://mail.google.com/'] },
            imap: { host: 'imap.gmail.com', port: 993 },
            smtp: { host: 'smtp.gmail.com', port: 465 },
          };
        }
        if (method === 'chariox.oauth.start') return { flow_id: 'oauth-flow-1', status: 'awaiting_callback' };
        return {};
      },
      callbacks,
    });
    controller.open({ accounts: [], preferences: {}, availableActions: [] }, 'setup');
    walk(setupPanel, (n) => n.tagName === 'INPUT' && n.type === 'email')[0].value = 'alice@gmail.com';
    const discoverBtn = walk(
      setupPanel,
      (n) => n.tagName === 'BUTTON' && (n.dataset.setupAction === 'discover' || n.textContent.includes('Discover')),
    )[0];
    await discoverBtn.click();
    const oauthBtn = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent.includes('Sign in with Google'))[0];
    await body({ controller, oauthBtn, intervals, setupPanel, accountsPanel, calls });
  } finally {
    globalThis.document = origDocument;
    globalThis.setInterval = origSetInterval;
    globalThis.clearInterval = origClearInterval;
  }
}

describe('an account whose mail does not come', () => {
  const servers = { imap: { host: 'imap.example.org', port: 993 }, smtp: { host: 'smtp.example.org', port: 465 } };
  const google = { id: 'work', vaultAccountLabel: 'work', email: 'alice@example.org', displayName: 'Alice', provider: 'google', authKind: 'oauth2', imap: { host: 'imap.gmail.com', port: 993 }, smtp: { host: 'smtp.gmail.com', port: 465 } };
  const own = { id: 'own', vaultAccountLabel: 'own', email: 'bob@example.org', displayName: 'Bob', provider: 'generic', authKind: 'app_password', ...servers };
  const state = { accounts: [google, own], preferences: {}, availableActions: [] };
  const button = (panel, text) => walk(panel, (n) => n.tagName === 'BUTTON' && n.textContent === text)[0];
  const manual = (panel) => walk(panel, (n) => n.tagName === 'DETAILS')[0];

  it('signs in again with the provider Mail knows, also for an address at a company', async () => {
    await withSettingsForm(async () => undefined, async ({ controller, setupPanel, calls }) => {
      calls.length = 0;
      controller.open(state, 'setup', { account: google });
      assert.equal(manual(setupPanel).open, false);
      await button(setupPanel, 'Sign in with Google').click();
      assert.deepEqual(calls.map(({ method }) => method), ['chariox.oauth.start']);
      assert.equal(calls[0].input.email, 'alice@example.org');
      assert.equal(calls[0].input.account, 'work');
      controller.close();
    });
  });

  it('shows its mail servers and opens the form with them', async () => {
    await withSettingsForm(async () => undefined, async ({ controller, setupPanel, accountsPanel }) => {
      controller.open(state, 'accounts', { account: own });
      const shown = walk(accountsPanel, (n) => n.textContent.includes('imap.example.org'))[0];
      assert.equal(shown?.textContent, 'Mail servers: imap.example.org (port 993) and smtp.example.org (port 465)');
      await button(accountsPanel, 'Set up again').click();
      assert.equal(manual(setupPanel).open, true);
      const values = walk(setupPanel, (n) => n.tagName === 'INPUT').map((n) => n.value);
      for (const value of ['bob@example.org', 'Bob', 'own', 'imap.example.org', 'smtp.example.org']) {
        assert.ok(values.includes(value), `${value}: ${values}`);
      }
    });
  });
});

describe('mail_setup_plan real entry point (MailActions.mailSetupPlan)', () => {
  it('routes email string and preferredRoute through MailActions.mailSetupPlan', async () => {
    const dir = makeTempDir('chariox-mail-m2-tool-');
    try {
      const db = new MailDatabase(dir);
      const actions = new MailActions({ db });

      // Gmail default -> OAuth2 with kernel StartAppOAuth/GetAppOAuthStatus/CancelAppOAuth step
      const gmailOAuth = await actions.mailSetupPlan({
        email: 'user@gmail.com',
      });
      assert.equal(gmailOAuth.ok, true);
      assert.equal(gmailOAuth.providerId, 'google');
      assert.equal(gmailOAuth.authMode, 'oauth2');
      assert.equal(gmailOAuth.oauth.redirectContract.mode, 'loopback_ip');
      assert.equal(gmailOAuth.steps[0].availability, 'ready');
      assert.deepEqual(gmailOAuth.steps[0].kernelRequests, [
        'StartAppOAuth',
        'GetAppOAuthStatus',
        'CancelAppOAuth',
      ]);
      assert.deepEqual(gmailOAuth.steps[0].hostMethods, [
        'chariox.oauth.start',
        'chariox.oauth.status',
        'chariox.oauth.cancel',
      ]);
      assertOnlyRegisteredCardTypes(gmailOAuth);

      // preferredRoute: 'app_password' is respected through the real action entry point
      const gmailAppPw = await actions.mailSetupPlan({
        email: 'user@gmail.com',
        preferredRoute: 'app_password',
      });
      assert.equal(gmailAppPw.ok, true);
      assert.equal(gmailAppPw.providerId, 'google');
      assert.equal(gmailAppPw.authMode, 'app_password');
      assert.equal(gmailAppPw.steps[0].kind, 'browser_assisted_secret');
      assertOnlyRegisteredCardTypes(gmailAppPw);

      // Outlook / Microsoft 365 -> OAuth2 only with localhost loopback contract
      const outlook = await actions.mailSetupPlan({
        email: 'user@outlook.com',
      });
      assert.equal(outlook.ok, true);
      assert.equal(outlook.providerId, 'microsoft');
      assert.equal(outlook.authMode, 'oauth2');
      assert.deepEqual(outlook.availableAuthModes, ['oauth2']);
      assert.equal(outlook.oauth.redirectContract.mode, 'loopback_localhost');
      assertOnlyRegisteredCardTypes(outlook);

      // Invalid email returns structured invalid_email guidance
      const invalid = await actions.mailSetupPlan({ email: 'not-an-email' });
      assert.equal(invalid.ok, false);
      assert.equal(invalid.errorCode, 'invalid_email');
      assertOnlyRegisteredCardTypes(invalid);

      // authError diagnosis attaches structured guidance without raw dumps
      const diagnosed = await actions.mailSetupPlan({
        email: 'alice@outlook.com',
        authError: {
          responseText: 'NO User is authenticated but not connected. AADSTS65001',
        },
      });
      assert.equal(diagnosed.diagnosis.code, 'imap_disabled_by_tenant');
      assert.equal(diagnosed.diagnosis.agentCard.cardType, 'Question');
      assertOnlyRegisteredCardTypes(diagnosed);

      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('covers Yahoo/AOL portal fallback gate, iCloud/Fastmail app-password, Proton v1, and manual IMAP', async () => {
    const yahooOAuth = await mailSetupPlan('person@yahoo.com');
    assert.equal(yahooOAuth.providerId, 'yahoo');
    assert.equal(yahooOAuth.authMode, 'oauth2');
    assert.equal(yahooOAuth.fallbackPlan.authMode, 'app_password');
    assertOnlyRegisteredCardTypes(yahooOAuth);

    const yahooBlocked = await mailSetupPlan('person@yahoo.com', { oauthPortalBlocked: true });
    assert.equal(yahooBlocked.authMode, 'app_password');
    assert.match(yahooBlocked.oauthBlockedReason, /portal rejected/i);
    assertOnlyRegisteredCardTypes(yahooBlocked);

    const icloud = await mailSetupPlan('person@icloud.com');
    assert.equal(icloud.providerId, 'icloud');
    assert.equal(icloud.authMode, 'app_password');
    assert.equal(icloud.steps[0].securityUrl, 'https://account.apple.com');
    assertOnlyRegisteredCardTypes(icloud);

    const fastmail = await mailSetupPlan('person@fastmail.com');
    assert.equal(fastmail.providerId, 'fastmail');
    assert.equal(fastmail.authMode, 'app_password');
    assertOnlyRegisteredCardTypes(fastmail);

    const proton = await mailSetupPlan('person@proton.me');
    assert.equal(proton.ok, false);
    assert.equal(proton.errorCode, 'proton_unsupported_v1');
    assert.equal(proton.guidance.agentCard.cardType, 'Question');
    assertOnlyRegisteredCardTypes(proton);

    const manual = await mailSetupPlan('person@selfhosted.invalid', {
      discoverFn: async (addr) => ({
        found: false,
        source: 'manual',
        email: addr,
        providerId: 'generic',
        suggestedImap: { host: 'imap.selfhosted.invalid', port: 993, tls: true, starttls: false },
        suggestedSmtp: { host: 'smtp.selfhosted.invalid', port: 587, tls: false, starttls: true },
      }),
    });
    assert.equal(manual.ok, true);
    assert.equal(manual.manualRequired, true);
    assert.equal(manual.steps[0].id, 'confirm_manual_servers');
    assertOnlyRegisteredCardTypes(manual);
  });

  it('rejects any unregistered card type and keeps all OAuth redirect contracts kernel-owned', () => {
    for (const [id, contract] of Object.entries(OAUTH_PROVIDER_CONTRACTS)) {
      assert.equal(contract.redirectContract.kernelOwned, true, `${id} must be kernel-owned`);
      assert.equal(contract.pkceMethod, 'S256', `${id} must enforce PKCE S256`);
    }
    assert.throws(
      () => assertOnlyRegisteredCardTypes({ cardType: 'fake_custom_oauth_card' }),
      (err) => err.code === 'UNREGISTERED_CARD_TYPE',
    );
    assert.ok(REGISTERED_MAIL_SETUP_CARDS.includes('app_binding_permission'));
  });
});

describe('classifyMailAuthError & MailSyncEngine error handling', () => {
  it('distinguishes non-auth sync failures from auth failures and preserves original errors', async () => {
    const dir = makeTempDir('chariox-mail-m2-sync-err-');
    try {
      const db = new MailDatabase(dir);
      db.upsertAccount({
        id: 'acct-ms',
        email: 'alice@contoso.com',
        providerId: 'microsoft',
        authKind: 'oauth2',
        vaultAccountLabel: 'work',
        vaultBindingId: 'vb-1',
        imap: { host: 'outlook.office365.com', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.office365.com', port: 587, tls: false, starttls: true },
      });

      const logged = [];
      const log = { write: (level, msg, meta) => logged.push({ level, msg, meta }) };

      // 1. Non-auth errors must NOT be turned into auth_failed
      for (const nonAuth of [
        Object.assign(new Error('socket hang up ECONNRESET'), { code: 'ECONNRESET' }),
        Object.assign(new Error('Active binding mismatch'), { code: 'BINDING_MISMATCH' }),
        Object.assign(new Error('Peer not bound'), { code: 'ENDPOINT_NOT_BOUND' }),
        Object.assign(new Error('SQLITE_BUSY: database is locked'), { code: 'SQLITE_BUSY' }),
        Object.assign(new Error('Mailbox INBOX does not exist'), { code: 'NO_MAILBOX' }),
      ]) {
        const direct = classifyMailAuthError(nonAuth, {
          providerId: 'microsoft',
          authKind: 'oauth2',
          email: 'alice@contoso.com',
        });
        assert.equal(direct.code, 'not_auth_error');
        assert.equal(direct.isAuthError, false);

        const engine = new MailSyncEngine({
          db,
          log,
          createImapClient: () => ({
            connect: async () => {
              throw nonAuth;
            },
            logout: async () => {},
            close: () => {},
          }),
        });
        await assert.rejects(
          () => engine.syncAccount('acct-ms'),
          (err) => err === nonAuth && err.code === nonAuth.code,
        );
        const acct = db.getAccount('acct-ms');
        assert.equal(acct.lastErrorCode, nonAuth.code);
      }

      // 2. OAuth2 account hitting AUTHENTICATIONFAILED / 535 is a refused sign-in: not expired (NEVER app_password_required)
      const oauthAuthErr = Object.assign(new Error('AUTHENTICATIONFAILED 535 5.7.3'), {
        code: 'EAUTH',
        responseText: 'AUTHENTICATIONFAILED',
      });
      const oauthEngine = new MailSyncEngine({
        db,
        log,
        createImapClient: () => ({
          connect: async () => {
            throw oauthAuthErr;
          },
          logout: async () => {},
          close: () => {},
        }),
      });
      await assert.rejects(
        () => oauthEngine.syncAccount('acct-ms'),
        (err) => {
          assert.equal(err.code, 'sign_in_refused');
          assert.ok(err.guidance);
          assert.equal(err.guidance.code, 'sign_in_refused');
          assert.equal(err.agentCard.cardType, 'popup_browser_region');
          assert.doesNotMatch(err.message, /app password/i);
          return true;
        },
      );
      assert.equal(db.getAccount('acct-ms').lastErrorCode, 'sign_in_refused');

      // 3. Password account hitting AUTHENTICATIONFAILED gets app_password_required
      db.upsertAccount({
        id: 'acct-icloud',
        email: 'alice@icloud.com',
        providerId: 'icloud',
        authKind: 'app_password',
        vaultAccountLabel: 'icloud',
        vaultBindingId: 'vb-2',
        imap: { host: 'imap.mail.me.com', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.mail.me.com', port: 587, tls: false, starttls: true },
      });
      const appPwEngine = new MailSyncEngine({
        db,
        log,
        createImapClient: () => ({
          connect: async () => {
            throw Object.assign(new Error('AUTHENTICATIONFAILED'), { code: 'EAUTH' });
          },
          logout: async () => {},
          close: () => {},
        }),
      });
      await assert.rejects(
        () => appPwEngine.syncAccount('acct-icloud'),
        (err) => err.code === 'app_password_required' && err.agentCard.cardType === 'vault_secret_request',
      );

      // 4. Vault locked, untrusted cert, M365 tenant block
      const tenant = classifyMailAuthError(
        { responseText: 'NO User is authenticated but not connected. AADSTS65001' },
        { providerId: 'microsoft', authKind: 'oauth2' },
      );
      assert.equal(tenant.code, 'imap_disabled_by_tenant');
      assert.equal(tenant.agentCard.cardType, 'Question');
      assert.doesNotMatch(tenant.summary, /AADSTS65001/);

      const cert = classifyMailAuthError(
        { message: 'TLS_HANDSHAKE_FAILED: self-signed certificate' },
        { providerId: 'generic' },
      );
      assert.equal(cert.code, 'cert_untrusted');

      const locked = classifyMailAuthError({ code: 'vault_locked' });
      assert.equal(locked.code, 'vault_locked');
      assert.equal(locked.agentCard.cardType, 'vault_unlock');
      assertOnlyRegisteredCardTypes(locked, { allowVaultUnlock: true });

      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

// The row that holds the "Sign in with <provider>" button hides itself when the form's method is not OAuth.
const offlineDiscovery = (email) => discoverMailConfig(email, {
  fetchFn: async () => { throw new Error('offline'); },
  dns: { resolveMx: async () => [], resolveSrv: async () => [] },
});
const signInRowHidden = (setupPanel) => {
  const row = walk(setupPanel, (n) => (n.children ?? []).some((c) => c.tagName === 'BUTTON' && c.textContent === 'Sign in with Google'))[0];
  return row.classList.contains('hidden');
};

describe('Add Account starts on the route discovery recommends', () => {
  it('a Gmail address shows "Sign in with Google" without touching the Authentication method', async () => {
    const discovery = await offlineDiscovery('alice@gmail.com');
    assert.equal(discovery.recommendedAuth, 'oauth2', 'the real Gmail record names OAuth as its route');
    await withSettingsForm(
      async (method) => (method === 'mail_setup_discover' ? discovery : undefined),
      async ({ setupPanel }) => {
        const method = walk(setupPanel, (n) => n.tagName === 'SELECT')[0];
        assert.equal(method.value, 'oauth2');
        assert.equal(signInRowHidden(setupPanel), false);
      },
    );
  });

  it('Exchange autodiscover and a custom domain that list OAuth2 stay on App password: Mail has no sign-in for them', async () => {
    for (const discovery of [
      { found: true, source: 'autodiscover', providerId: 'exchange', authModes: ['oauth2', 'app_password'], recommendedAuth: 'oauth2', imap: { host: 'outlook.example.com', port: 993 }, smtp: { host: 'smtp.example.com', port: 587 } },
      { found: true, source: 'autoconfig', providerId: 'autoconfig', authModes: ['oauth2', 'app_password'], recommendedAuth: 'oauth2', imap: { host: 'imap.example.org', port: 993 }, smtp: { host: 'smtp.example.org', port: 465 } },
    ]) {
      await withSettingsForm(
        async (method) => (method === 'mail_setup_discover' ? discovery : undefined),
        async ({ setupPanel }) => {
          assert.equal(walk(setupPanel, (n) => n.tagName === 'SELECT')[0].value, 'app_password', discovery.providerId);
        },
      );
    }
  });

  it('a provider that recommends an app password does not offer Google sign-in', async () => {
    await withSettingsForm(
      async (method) => (method === 'mail_setup_discover'
        ? { found: true, source: 'autoconfig', providerId: 'generic', recommendedAuth: 'app_password', imap: { host: 'imap.example.com', port: 993 }, smtp: { host: 'smtp.example.com', port: 465 } }
        : undefined),
      async ({ setupPanel }) => {
        assert.equal(walk(setupPanel, (n) => n.tagName === 'SELECT')[0].value, 'app_password');
      },
    );
  });
});

describe('mail_open_add_account (agent asks Mail to show Add Account)', () => {
  it('records one open_add_account change with the address and nothing else', () => {
    const dir = makeTempDir('chariox-mail-open-add-');
    try {
      const actions = new MailActions({ db: new MailDatabase(dir) });
      assert.deepEqual(actions.mailOpenAddAccount({ email: ' Alice@Gmail.com ' }), { ok: true, email: 'Alice@Gmail.com' });
      const { changes } = actions.viewChanges({ since: 0 });
      assert.equal(changes.length, 1);
      assert.equal(changes[0].delta.kind, 'open_add_account');
      assert.deepEqual(changes[0].delta.detail, { email: 'Alice@Gmail.com' });
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('refuses anything that is not a single address, and records nothing', () => {
    const dir = makeTempDir('chariox-mail-open-add-');
    try {
      const actions = new MailActions({ db: new MailDatabase(dir) });
      for (const email of [undefined, '', 'alice', 'a@b', 'a b@c.d', 'a@b.c, d@e.f', 7, `${'x'.repeat(250)}@a.bc`]) {
        assert.throws(() => actions.mailOpenAddAccount({ email }), (err) => err.code === 'INVALID_INPUT', String(email));
      }
      assert.deepEqual(actions.viewChanges({ since: 0 }).changes, []);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('is declared for agents and the person with the same input, and answered by the runtime', () => {
    const root = path.join(import.meta.dirname, '..');
    const tool = JSON.parse(fs.readFileSync(path.join(root, 'schemas/tools.json'), 'utf8')).tools.find((t) => t.name === 'mail_open_add_account');
    const action = JSON.parse(fs.readFileSync(path.join(root, 'schemas/ui-actions.json'), 'utf8')).uiActions.find((a) => a.name === 'mail_open_add_account');
    assert.ok(tool && action, 'declared in tools.json and ui-actions.json');
    assert.deepEqual(action.inputSchema, tool.inputSchema);
    const groupOf = (name) => JSON.parse(fs.readFileSync(path.join(root, 'app.json'), 'utf8')).agentActions.find((entry) => entry.actions.includes(name));
    const group = groupOf('mail_open_add_account');
    assert.equal(group.does, 'change');
    // It only opens the form, and looking changes nothing: neither may raise a question of its own.
    assert.deepEqual([group.labels, group.start], [undefined, undefined]);
    for (const look of ['mail_sign_in_status', 'mail_setup_discover', 'mail_setup_plan']) assert.equal(groupOf(look).id, 'read', look);
    assert.match(fs.readFileSync(path.join(root, 'runtime/index.mjs'), 'utf8'), /mail_open_add_account: \(input\) => actions\.mailOpenAddAccount\(input\)/);
  });

  it('Settings opened with an address fills it in and discovers its servers', async () => {
    await withSettingsForm(
      async (method) => (method === 'mail_setup_discover' ? await offlineDiscovery('carol@gmail.com') : undefined),
      async ({ controller, setupPanel, calls }) => {
        calls.length = 0;
        controller.open({ accounts: [], preferences: {}, availableActions: [] }, 'setup', { email: 'carol@gmail.com' });
        await new Promise((resolve) => setImmediate(resolve));
        assert.equal(walk(setupPanel, (n) => n.tagName === 'INPUT' && n.type === 'email')[0].value, 'carol@gmail.com');
        assert.deepEqual(calls.filter((c) => c.method === 'mail_setup_discover').map((c) => c.input), [{ email: 'carol@gmail.com' }]);
        assert.equal(signInRowHidden(setupPanel), false, 'Google route selected, Sign in with Google offered');
      },
    );
  });
});

describe('Add Account on a phone: what the screen shows', () => {
  it('the Settings tabs never shrink into each other (flex-shrink: 0 on .settings-tab)', () => {
    const css = fs.readFileSync(path.join(import.meta.dirname, '../ui/styles.css'), 'utf8');
    const block = /\.settings-tab \{([^}]*)\}/.exec(css)?.[1] ?? '';
    assert.match(block, /flex-shrink:\s*0/, 'a tab keeps its own width; the row scrolls instead');
    assert.match(block, /white-space:\s*nowrap/);
  });

  it('row 1354: neither OAuth nor app-password Manual setup prints raw CLI grant commands in person-facing UI', async () => {
    const allText = (node) => walk(node, (n) => typeof n.textContent === 'string' && n.textContent.length > 0).map((n) => n.textContent).join('\n');
    const gmail = await offlineDiscovery('alice@gmail.com');
    await withSettingsForm(
      async (method) => (method === 'mail_setup_discover' ? gmail : undefined),
      async ({ setupPanel }) => {
        const text = allText(setupPanel);
        assert.doesNotMatch(text, /CLI grant:|\/app account grant/);
        assert.doesNotMatch(text, /ISPDB|HTTPS autoconfig|DNS SRV/i);
      },
    );
    await withSettingsForm(
      async (method) => (method === 'mail_setup_discover'
        ? { found: true, source: 'autoconfig', providerId: 'generic', recommendedAuth: 'app_password', imap: { host: 'imap.example.com', port: 993 }, smtp: { host: 'smtp.example.com', port: 465 } }
        : undefined),
      async ({ setupPanel }) => {
        const manual = walk(setupPanel, (n) => n.tagName === 'DETAILS')[0];
        assert.ok(manual, 'manual setup disclosure exists');
        assert.equal(manual.open, true, 'app-password discovery expands Manual setup');
        assert.doesNotMatch(allText(setupPanel), /CLI grant:|\/app account grant/);
        assert.match(allText(manual), /app password stored in Chariox Vault/i);
      },
    );
  });

  it('row 1327: UI registers accounts with kernel vaultAccountLabel as id so standing grants match', async () => {
    const registered = [];
    await withSettingsForm(
      async (method, input) => {
        if (method === 'mail_setup_discover') {
          return {
            found: true,
            source: 'autoconfig',
            providerId: 'generic',
            recommendedAuth: 'app_password',
            imap: { host: 'imap.example.com', port: 993 },
            smtp: { host: 'smtp.example.com', port: 465 },
          };
        }
        if (method === 'mail_account_register') {
          registered.push(input);
          return { registered: true, account: input };
        }
        return undefined;
      },
      async ({ setupPanel }) => {
        const saveBtn = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Save account')[0];
        assert.ok(saveBtn, 'Save account button exists');
        await saveBtn.click();
        assert.equal(registered.length, 1);
        assert.equal(registered[0].vaultAccountLabel, 'alice');
        assert.equal(
          registered[0].id,
          registered[0].vaultAccountLabel,
          'UI-registered account id must match vaultAccountLabel so an exception for the account matches mail_send(accountId)',
        );
      },
    );

    // Adding a second account with the same local part disambiguates to a unique kernel-valid slug.
    const origDocument = globalThis.document;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    try {
      const reg2 = [];
      const setupPanel = makeEl('div');
      const controller = createSettingsController({
        modalEl: makeEl('div'),
        tabsEl: makeEl('div'),
        panelsByTab: { setup: setupPanel },
        closeBtnEl: makeEl('button'),
        callBackend: async (method, input) => {
          if (method === 'mail_setup_discover') {
            return {
              found: true,
              source: 'autoconfig',
              providerId: 'generic',
              recommendedAuth: 'app_password',
              imap: { host: 'imap.work.com', port: 993 },
              smtp: { host: 'smtp.work.com', port: 465 },
            };
          }
          if (method === 'mail_account_register') {
            reg2.push(input);
            return { registered: true, account: input };
          }
          return undefined;
        },
        callbacks: {},
      });
      controller.open(
        { accounts: [{ id: 'alice', email: 'alice@gmail.com', vaultAccountLabel: 'alice' }], preferences: {}, availableActions: [] },
        'setup',
        { email: 'alice@work.com' },
      );
      await new Promise((resolve) => setImmediate(resolve));
      const saveBtn = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Save account')[0];
      await saveBtn.click();
      assert.equal(reg2.length, 1);
      assert.equal(reg2[0].vaultAccountLabel, 'alice-work-com');
      assert.equal(reg2[0].id, 'alice-work-com');
    } finally {
      globalThis.document = origDocument;
    }
  });

  it('derives distinct email-based labels on direct Manual setup save without discovery (no mail-acct overwrite)', async () => {
    const origDocument = globalThis.document;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    try {
      const registered = [];
      const setupPanel = makeEl('div');
      const controller = createSettingsController({
        modalEl: makeEl('div'),
        tabsEl: makeEl('div'),
        panelsByTab: { setup: setupPanel },
        closeBtnEl: makeEl('button'),
        callBackend: async (method, input) => {
          if (method === 'mail_account_register') {
            registered.push(input);
            return { registered: true, account: input };
          }
          return {};
        },
        callbacks: {},
      });

      // First manual save without running discovery: pre-filled 'mail-acct' must derive 'alice'.
      controller.open({ accounts: [], preferences: {}, availableActions: [] }, 'setup');
      const inputs1 = walk(setupPanel, (n) => n.tagName === 'INPUT');
      const email1 = inputs1.find((n) => n.type === 'email');
      email1.value = 'alice@work.example';
      const saveBtn1 = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Save account')[0];
      await saveBtn1.click();

      assert.equal(registered.length, 1);
      assert.equal(registered[0].id, 'alice');
      assert.equal(registered[0].vaultAccountLabel, 'alice');

      // Second manual save without discovery for another address must NOT overwrite 'mail-acct' or 'alice'.
      controller.open(
        {
          accounts: [{ id: 'alice', email: 'alice@work.example', vaultAccountLabel: 'alice' }],
          preferences: {},
          availableActions: [],
        },
        'setup',
      );
      const inputs2 = walk(setupPanel, (n) => n.tagName === 'INPUT');
      inputs2.find((n) => n.type === 'email').value = 'bob@home.example';
      const vaultInp2 = inputs2.find((n) => n.value === 'mail-acct');
      assert.ok(vaultInp2, 'Vault label starts with placeholder before discovery');
      vaultInp2.value = '   '; // whitespace-only must also derive from email
      const saveBtn2 = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Save account')[0];
      await saveBtn2.click();

      assert.equal(registered.length, 2);
      assert.equal(registered[1].id, 'bob');
      assert.equal(registered[1].vaultAccountLabel, 'bob');

      // Third manual save with colliding local part on a different domain disambiguates via slug.
      controller.open(
        {
          accounts: [
            { id: 'alice', email: 'alice@work.example', vaultAccountLabel: 'alice' },
            { id: 'bob', email: 'bob@home.example', vaultAccountLabel: 'bob' },
          ],
          preferences: {},
          availableActions: [],
        },
        'setup',
      );
      walk(setupPanel, (n) => n.tagName === 'INPUT' && n.type === 'email')[0].value = 'alice@personal.example';
      const saveBtn3 = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Save account')[0];
      await saveBtn3.click();

      assert.equal(registered.length, 3);
      assert.equal(registered[2].id, 'alice-personal-example');
      assert.equal(registered[2].vaultAccountLabel, 'alice-personal-example');
    } finally {
      globalThis.document = origDocument;
    }
  });

  it('exposes vaultAccountLabel on viewState().accounts for live UI collision checks', async () => {
    const dir = makeTempDir('chariox-mail-viewstate-label-');
    try {
      const db = new MailDatabase(dir);
      const actions = new MailActions({ db });
      await actions.mailAccountRegister({
        id: 'legacy-acc',
        email: 'alice@gmail.com',
        authKind: 'oauth2',
        vaultAccountLabel: 'alice',
        providerId: 'google',
        imap: { host: 'imap.gmail.com', port: 993, tls: true, username: 'alice@gmail.com' },
        smtp: { host: 'smtp.gmail.com', port: 465, tls: true, username: 'alice@gmail.com' },
      });
      const vs = actions.viewState();
      assert.equal(vs.accounts.length, 1);
      assert.equal(vs.accounts[0].id, 'legacy-acc');
      assert.equal(vs.accounts[0].vaultAccountLabel, 'alice');
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('starts Google-first in plain words with Manual setup collapsed and zero technical jargon visible', async () => {
    const origDocument = globalThis.document;
    globalThis.document = { createElement: (tag) => makeEl(tag) };
    try {
      const calls = [];
      const setupPanel = makeEl('div');
      const controller = createSettingsController({
        modalEl: makeEl('div'),
        tabsEl: makeEl('div'),
        panelsByTab: { setup: setupPanel },
        closeBtnEl: makeEl('button'),
        callBackend: async (method, input) => {
          calls.push({ method, input });
          if (method === 'chariox.oauth.start') return { flow_id: 'oauth-google-direct', status: 'awaiting_callback' };
          return {};
        },
        callbacks: {},
      });
      controller.open({ accounts: [], preferences: {}, availableActions: [] }, 'setup');

      const manual = walk(setupPanel, (n) => n.tagName === 'DETAILS')[0];
      assert.ok(manual, 'Manual setup disclosure is present');
      assert.equal(manual.open, false, 'Manual setup starts collapsed');

      const visibleText = (function collect(node) {
        if (node === manual) return '';
        let out = node.textContent || '';
        for (const c of node.children ?? []) out += '\n' + collect(c);
        return out;
      })(setupPanel);
      assert.doesNotMatch(visibleText, /\b(IMAP|SMTP|ISPDB|autoconfig|DNS SRV|143|465|587|993|2525)\b/i);

      const googleBtn = walk(setupPanel, (n) => n.tagName === 'BUTTON' && n.textContent === 'Sign in with Google')[0];
      assert.ok(googleBtn, 'Sign in with Google primary CTA is visible before discovery');

      // Tapping without an email guides in plain words without starting OAuth.
      await googleBtn.click();
      assert.equal(calls.filter((c) => c.method === 'chariox.oauth.start').length, 0);

      // Entering a Gmail address and tapping Sign in with Google starts OAuth directly (no discover click needed).
      walk(setupPanel, (n) => n.tagName === 'INPUT' && n.type === 'email')[0].value = 'miguel@gmail.com';
      await googleBtn.click();
      const startCalls = calls.filter((c) => c.method === 'chariox.oauth.start');
      assert.equal(startCalls.length, 1);
      assert.deepEqual(startCalls[0].input, { sign_in: 'google', account: 'miguel', email: 'miguel@gmail.com' });
      assert.equal(manual.open, false, 'Google OAuth keeps Manual setup collapsed');
      controller.close();
    } finally {
      globalThis.document = origDocument;
    }
  });

  it('uses concise unclipped phone tab labels while keeping all four data-settings-tab hooks', () => {
    const html = fs.readFileSync(path.join(import.meta.dirname, '../ui/index.html'), 'utf8');
    const tabs = [...html.matchAll(/data-settings-tab="([^"]+)"[^>]*>([^<]+)</g)].map((m) => [m[1], m[2].trim()]);
    assert.deepEqual(tabs, [
      ['setup', 'Add'],
      ['accounts', 'Accounts'],
      ['display', 'Display'],
      ['privacy', 'Privacy'],
    ]);
  });
});
