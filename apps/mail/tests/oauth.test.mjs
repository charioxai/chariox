import assert from 'node:assert/strict';
import http from 'node:http';
import { describe, it } from 'node:test';
import {
  OAUTH_PROVIDER_CONTRACTS,
  REGISTERED_MAIL_SETUP_CARDS,
  SingleFlightOAuthRefresher,
  assertOnlyRegisteredCardTypes,
  buildOAuthAuthorizationUrl,
  classifyMailAuthError,
  collectCardTypes,
  computePkceS256Challenge,
  exchangeOAuthCode,
  generatePkcePair,
  mail_setup_plan,
  refreshOAuthToken,
  validateKernelRedirectUri,
} from '../runtime/oauth-setup.mjs';
import { discoverMailConfig } from '../runtime/autoconfig.mjs';

const SETUP_CARD_SET = new Set(REGISTERED_MAIL_SETUP_CARDS);

function assertPlanCardsAndInvariants(plan) {
  const used = assertOnlyRegisteredCardTypes(plan);
  for (const card of used) {
    assert.ok(SETUP_CARD_SET.has(card), `Unexpected card type: ${card}`);
  }
  const serialized = JSON.stringify(plan);
  assert.ok(!serialized.includes('staging.chariox.com'), 'Must never reference a Cloud callback');
  assert.ok(!serialized.includes('cloud.chariox.com'), 'Must never reference a Cloud callback');
  assert.ok(!serialized.includes('client_secret'), 'Must never embed hardcoded client_secret');
}

function startMockOAuthServer(handler) {
  return new Promise((resolve, reject) => {
    const server = http.createServer(async (req, res) => {
      try {
        const chunks = [];
        for await (const chunk of req) chunks.push(chunk);
        const bodyText = Buffer.concat(chunks).toString('utf8');
        const form = new URLSearchParams(bodyText);
        const out = await handler({ req, form });
        const payload = JSON.stringify(out.body);
        res.writeHead(out.status ?? 200, {
          'content-type': 'application/json',
          'cache-control': 'no-store',
        });
        res.end(payload);
      } catch (err) {
        res.writeHead(500, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ error: 'server_error', error_description: String(err?.message || err) }));
      }
    });
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const addr = server.address();
      resolve({
        url: `http://127.0.0.1:${addr.port}/token`,
        close: () => new Promise((done) => server.close(done)),
      });
    });
  });
}

describe('PKCE S256 math & RFC 8252 kernel-owned redirect contract', () => {
  it('matches the RFC 7636 Appendix B S256 test vector', () => {
    const verifier = 'dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk';
    const expectedChallenge = 'E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM';
    assert.equal(computePkceS256Challenge(verifier), expectedChallenge);
  });

  it('generates high-entropy PKCE pairs with valid base64url charset and S256 challenge', () => {
    const a = generatePkcePair();
    const b = generatePkcePair();
    assert.equal(a.codeChallengeMethod, 'S256');
    assert.equal(a.codeVerifier.length, 43);
    assert.match(a.codeVerifier, /^[A-Za-z0-9_-]{43}$/);
    assert.match(a.codeChallenge, /^[A-Za-z0-9_-]{43}$/);
    assert.equal(computePkceS256Challenge(a.codeVerifier), a.codeChallenge);
    assert.notEqual(a.codeVerifier, b.codeVerifier);
    assert.notEqual(a.state, b.state);
    assert.throws(() => computePkceS256Challenge('too-short'), { code: 'INVALID_PKCE_VERIFIER' });
  });

  it('accepts kernel-local redirects and rejects remote/Cloud callback URIs', () => {
    assert.ok(validateKernelRedirectUri('http://127.0.0.1:43199/oauth/callback'));
    assert.ok(validateKernelRedirectUri('http://localhost:43199/oauth/callback'));
    assert.ok(validateKernelRedirectUri('com.chariox.mail://oauth2redirect'));

    for (const forbidden of [
      'https://staging.chariox.com/oauth/callback',
      'https://cloud.chariox.com/api/oauth/callback',
      'http://evil.example/oauth/callback',
      'http://user:pass@127.0.0.1:43199/oauth/callback',
      'javascript:alert(1)',
    ]) {
      assert.throws(() => validateKernelRedirectUri(forbidden), { code: 'redirect_rejected' });
    }
  });

  it('builds validated PKCE S256 authorization URLs for Microsoft, Google, Yahoo, and AOL', () => {
    const pkce = generatePkcePair();
    const msUrl = new URL(
      buildOAuthAuthorizationUrl({
        providerId: 'microsoft',
        clientId: 'ms-client-id',
        redirectUri: 'http://localhost:49152/oauth/callback',
        codeChallenge: pkce.codeChallenge,
        state: pkce.state,
        loginHint: 'alice@contoso.com',
      }),
    );
    assert.equal(msUrl.origin, 'https://login.microsoftonline.com');
    assert.equal(msUrl.searchParams.get('response_type'), 'code');
    assert.equal(msUrl.searchParams.get('code_challenge_method'), 'S256');
    assert.equal(msUrl.searchParams.get('code_challenge'), pkce.codeChallenge);
    assert.equal(msUrl.searchParams.get('state'), pkce.state);
    assert.equal(msUrl.searchParams.get('login_hint'), 'alice@contoso.com');
    assert.ok(msUrl.searchParams.get('scope').includes('https://outlook.office.com/IMAP.AccessAsUser.All'));
    assert.ok(msUrl.searchParams.get('scope').includes('https://outlook.office.com/SMTP.Send'));

    const googleUrl = new URL(
      buildOAuthAuthorizationUrl({
        providerId: 'google',
        clientId: 'google-client-id',
        redirectUri: 'http://127.0.0.1:49153/oauth/callback',
        codeChallenge: pkce.codeChallenge,
        state: pkce.state,
      }),
    );
    assert.equal(googleUrl.origin, 'https://accounts.google.com');
    assert.equal(googleUrl.searchParams.get('access_type'), 'offline');
    assert.equal(googleUrl.searchParams.get('prompt'), 'consent');
    assert.equal(googleUrl.searchParams.get('scope'), 'https://mail.google.com/');

    assert.equal(OAUTH_PROVIDER_CONTRACTS.microsoft.clientIdEnv, 'CHARIOX_OAUTH_MICROSOFT_CLIENT_ID');
    assert.equal(OAUTH_PROVIDER_CONTRACTS.google.clientIdEnv, 'CHARIOX_OAUTH_GOOGLE_CLIENT_ID');
    assert.equal(OAUTH_PROVIDER_CONTRACTS.yahoo.clientIdEnv, 'CHARIOX_OAUTH_YAHOO_CLIENT_ID');
  });
});

describe('Local mock OAuth token server: code exchange, single-flight refresh & invalid_grant', () => {
  it('exchanges PKCE authorization code, renews via single-flight refresh, and maps invalid_grant to reauth_required', async () => {
    const pkce = generatePkcePair();
    const issuedCode = 'code-abc-123';
    const redirectUri = 'http://127.0.0.1:49999/oauth/callback';
    let refreshHits = 0;
    let revoked = false;
    let clockMs = 1_700_000_000_000;

    const mock = await startMockOAuthServer(async ({ form }) => {
      const grantType = form.get('grant_type');
      if (grantType === 'authorization_code') {
        assert.equal(form.get('code'), issuedCode);
        assert.equal(form.get('redirect_uri'), redirectUri);
        assert.equal(form.get('client_id'), 'test-client-id');
        assert.equal(computePkceS256Challenge(form.get('code_verifier')), pkce.codeChallenge);
        return {
          status: 200,
          body: {
            access_token: 'access-initial-1',
            refresh_token: 'refresh-initial-1',
            expires_in: 120,
            token_type: 'Bearer',
            scope: 'https://mail.google.com/',
          },
        };
      }
      if (grantType === 'refresh_token') {
        refreshHits += 1;
        await new Promise((r) => setTimeout(r, 30));
        if (revoked) {
          return {
            status: 400,
            body: {
              error: 'invalid_grant',
              error_description: 'AADSTS700082: Token refresh_token=super-secret-rt-999 has been expired or revoked',
            },
          };
        }
        assert.equal(form.get('refresh_token'), 'refresh-initial-1');
        return {
          status: 200,
          body: {
            access_token: `access-renewed-${refreshHits}`,
            refresh_token: `refresh-rotated-${refreshHits}`,
            expires_in: 3600,
            token_type: 'Bearer',
          },
        };
      }
      return { status: 400, body: { error: 'unsupported_grant_type' } };
    });

    try {
      // 1. Authorization code exchange with PKCE S256 verification on server.
      const exchanged = await exchangeOAuthCode({
        tokenEndpoint: mock.url,
        clientId: 'test-client-id',
        redirectUri,
        code: issuedCode,
        codeVerifier: pkce.codeVerifier,
        providerId: 'google',
        nowMs: () => clockMs,
      });
      assert.equal(exchanged.accessToken, 'access-initial-1');
      assert.equal(exchanged.refreshToken, 'refresh-initial-1');
      assert.equal(exchanged.expiresAtMs, clockMs + 120_000);

      // 2. Single-flight refresh: advance clock past skew window and fire 6 concurrent streams.
      clockMs += 90_000;
      const state = {
        tokenEndpoint: mock.url,
        clientId: 'test-client-id',
        providerId: 'google',
        scopes: ['https://mail.google.com/'],
        accessToken: exchanged.accessToken,
        refreshToken: exchanged.refreshToken,
        expiresAtMs: exchanged.expiresAtMs,
      };
      const refresher = new SingleFlightOAuthRefresher({ nowMs: () => clockMs });
      const results = await Promise.all(
        Array.from({ length: 6 }, () => refresher.getValidAccessToken('acct-1', state)),
      );
      assert.equal(refreshHits, 1, 'Concurrent IMAP/SMTP streams must deduplicate to 1 refresh');
      for (const r of results) {
        assert.equal(r.accessToken, 'access-renewed-1');
      }
      assert.equal(state.refreshToken, 'refresh-rotated-1');

      // Subsequent call within fresh lifetime hits cache with zero HTTP calls.
      const cached = await refresher.getValidAccessToken('acct-1', state);
      assert.equal(cached.accessToken, 'access-renewed-1');
      assert.equal(cached.refreshed, false);
      assert.equal(refreshHits, 1);

      // 3. Revoked refresh token -> `invalid_grant` maps cleanly to `reauth_required` without secret leakage.
      revoked = true;
      await assert.rejects(
        () =>
          refreshOAuthToken({
            tokenEndpoint: mock.url,
            clientId: 'test-client-id',
            refreshToken: 'super-secret-rt-999',
            providerId: 'microsoft',
            nowMs: () => clockMs,
          }),
        (err) => {
          assert.equal(err.code, 'reauth_required');
          assert.equal(err.guidance.code, 'reauth_required');
          assert.equal(err.guidance.surface, 'in_app_banner');
          const dumped = JSON.stringify(err.guidance) + err.message;
          assert.ok(!dumped.includes('super-secret-rt-999'), 'Must never leak refresh token');
          assert.ok(!dumped.includes('AADSTS700082'), 'Must never dump raw provider error codes');
          return true;
        },
      );
    } finally {
      await mock.close();
    }
  });
});

describe('classifyMailAuthError & simulated M365 imap_disabled_by_tenant guidance panel', () => {
  it('renders clear M365 imap_disabled_by_tenant guidance with zero raw dump and zero unregistered cards', () => {
    const rawImapFailure = {
      code: 'EAUTH',
      responseStatus: 'NO',
      serverResponseCode: 'AUTHENTICATIONFAILED',
      responseText:
        'NO AUTHENTICATE failed. User is authenticated but not connected. AADSTS65001 Bearer eyJhbGciOiJSUzI1NiJ9.secret',
      message: 'Command failed: A02 AUTHENTICATE XOAUTH2 ...',
    };

    const panel = classifyMailAuthError(rawImapFailure, {
      providerId: 'microsoft',
      authKind: 'oauth2',
      email: 'alice@contoso.com',
    });

    assert.equal(panel.code, 'imap_disabled_by_tenant');
    assert.equal(panel.surface, 'in_app_banner');
    assert.equal(panel.agentCard.cardType, 'Question');
    assert.ok(panel.actions.some((a) => a.id === 'switch_account'));
    assert.ok(panel.steps.length >= 2);
    assertOnlyRegisteredCardTypes(panel);

    const serialized = JSON.stringify(panel);
    assert.ok(!serialized.includes('AADSTS65001'), 'Zero raw AADSTS codes in UI guidance');
    assert.ok(!serialized.includes('XOAUTH2'), 'Zero raw IMAP command dumps in UI guidance');
    assert.ok(!serialized.includes('eyJhbGciOiJSUzI1NiJ9'), 'Zero raw bearer token material');
    assert.ok(!serialized.includes('AUTHENTICATIONFAILED'), 'Zero raw IMAP status dumps');
  });

  it('classifies reauth_required, cert_untrusted, app_password_required, proton_unsupported_v1, and vault_locked', () => {
    const reauth = classifyMailAuthError(
      { code: 'reauth_required', message: 'invalid_grant raw-secret-token' },
      { providerId: 'google', authKind: 'oauth2' },
    );
    assert.equal(reauth.code, 'reauth_required');
    assert.equal(reauth.surface, 'in_app_banner');
    assert.equal(reauth.agentCard.cardType, 'popup_browser_region');
    assert.ok(!JSON.stringify(reauth).includes('raw-secret-token'));
    assertOnlyRegisteredCardTypes(reauth);

    const cert = classifyMailAuthError(
      { code: 'TLS_HANDSHAKE_FAILED', message: 'invalid peer certificate: UnknownIssuer' },
      { providerId: 'generic' },
    );
    assert.equal(cert.code, 'cert_untrusted');
    assert.equal(cert.agentCard.cardType, 'Question');
    assert.ok(!JSON.stringify(cert).includes('UnknownIssuer'));
    assertOnlyRegisteredCardTypes(cert);

    const appPw = classifyMailAuthError(
      { code: 'EAUTH', responseText: '535 5.7.8 Application-specific password required' },
      { providerId: 'icloud', authKind: 'app_password' },
    );
    assert.equal(appPw.code, 'app_password_required');
    assert.equal(appPw.agentCard.cardType, 'vault_secret_request');
    assert.ok(appPw.steps[0].includes('account.apple.com'));
    assert.ok(!JSON.stringify(appPw).includes('535 5.7.8'));
    assertOnlyRegisteredCardTypes(appPw);

    const proton = classifyMailAuthError(
      { code: 'proton_unsupported_v1', unsupportedV1: true },
      { providerId: 'proton', email: 'alice@proton.me' },
    );
    assert.equal(proton.code, 'proton_unsupported_v1');
    assert.equal(proton.agentCard.cardType, 'Question');
    assertOnlyRegisteredCardTypes(proton);

    const locked = classifyMailAuthError({ code: 'vault_locked' });
    assert.equal(locked.code, 'vault_locked');
    assert.equal(locked.agentCard.cardType, 'vault_unlock');
    assertOnlyRegisteredCardTypes(locked, { allowVaultUnlock: true });

    // Confirm validator rejects any unregistered card type.
    assert.throws(
      () => assertOnlyRegisteredCardTypes({ cardType: 'mail_oauth_reauth_card' }),
      { code: 'UNREGISTERED_CARD_TYPE' },
    );
  });
});

describe('mail_setup_plan onboarding plans across all providers', () => {
  const discoverFn = (email, deps) => discoverMailConfig(email, deps);

  it('plans Gmail OAuth2 loopback PKCE (unverified warning) + App Password bridge', async () => {
    const oauthPlan = await mail_setup_plan('arroba.fortytwo@gmail.com', { discoverFn });
    assert.equal(oauthPlan.ok, true);
    assert.equal(oauthPlan.providerId, 'google');
    assert.equal(oauthPlan.authMode, 'oauth2');
    assert.equal(oauthPlan.unverifiedAppWarning, true);
    assert.equal(oauthPlan.oauth.redirectContract.template, 'http://127.0.0.1:<ephemeral>/oauth/callback');
    assert.equal(oauthPlan.fallbackPlan.authMode, 'app_password');
    assert.deepEqual(oauthPlan.tcpEndpoints, [
      { host: 'imap.gmail.com', port: 993, starttls: false },
      { host: 'smtp.gmail.com', port: 465, starttls: false },
    ]);
    assertPlanCardsAndInvariants(oauthPlan);

    const bridgePlan = await mail_setup_plan('arroba.fortytwo@gmail.com', {
      discoverFn,
      preferredAuth: 'app_password',
    });
    assert.equal(bridgePlan.authMode, 'app_password');
    const cards = collectCardTypes(bridgePlan);
    assert.ok(cards.has('credential_secret_capture'));
    assert.ok(cards.has('vault_secret_request'));
    assert.ok(cards.has('app_binding_permission'));
    assertPlanCardsAndInvariants(bridgePlan);

    // Google Workspace custom domain resolved via MX.
    const workspace = await mail_setup_plan('alice@acme-ws.test', {
      discoverFn,
      dns: {
        resolveMx: async () => ({ records: [{ priority: 10, host: 'aspmx.l.google.com' }] }),
      },
    });
    assert.equal(workspace.ok, true);
    assert.equal(workspace.providerId, 'google');
    assert.equal(workspace.source, 'mx_ispdb');
    assert.equal(workspace.authMode, 'oauth2');
    assertPlanCardsAndInvariants(workspace);
  });

  it('plans Outlook.com consumer and Microsoft 365 custom-domain tenants with localhost PKCE', async () => {
    const outlook = await mail_setup_plan('alice@outlook.com', { discoverFn });
    assert.equal(outlook.ok, true);
    assert.equal(outlook.providerId, 'microsoft');
    assert.equal(outlook.isM365Tenant, false);
    assert.equal(outlook.authMode, 'oauth2');
    assert.equal(outlook.oauth.redirectContract.template, 'http://localhost:<ephemeral>/oauth/callback');
    assert.deepEqual(outlook.tcpEndpoints, [
      { host: 'outlook.office365.com', port: 993, starttls: false },
      { host: 'smtp.office365.com', port: 587, starttls: true },
    ]);
    assertPlanCardsAndInvariants(outlook);

    const m365 = await mail_setup_plan('alice@contoso.test', {
      discoverFn,
      dns: {
        resolveMx: async () => ({
          records: [{ priority: 10, host: 'contoso-test.mail.protection.outlook.com' }],
        }),
      },
    });
    assert.equal(m365.ok, true);
    assert.equal(m365.providerId, 'microsoft');
    assert.equal(m365.isM365Tenant, true);
    assert.equal(m365.authMode, 'oauth2');
    assert.ok(m365.steps.some((s) => s.errorCode === 'imap_disabled_by_tenant'));
    assertPlanCardsAndInvariants(m365);
  });

  it('plans Yahoo & AOL kernel-owned redirect OAuth2 and app-password fallback gate', async () => {
    const yahoo = await mail_setup_plan('alice@yahoo.com', { discoverFn });
    assert.equal(yahoo.ok, true);
    assert.equal(yahoo.providerId, 'yahoo');
    assert.equal(yahoo.authMode, 'oauth2');
    assert.equal(yahoo.oauth.redirectContract.customScheme, 'com.chariox.mail://oauth2redirect');
    assert.equal(yahoo.oauth.redirectContract.fixedLoopback, 'http://127.0.0.1:43188/oauth/callback');
    assert.equal(yahoo.fallbackPlan.authMode, 'app_password');
    assertPlanCardsAndInvariants(yahoo);

    const aolFallback = await mail_setup_plan('alice@aol.com', {
      discoverFn,
      oauthPortalBlocked: true,
    });
    assert.equal(aolFallback.ok, true);
    assert.equal(aolFallback.providerId, 'aol');
    assert.equal(aolFallback.authMode, 'app_password');
    assert.equal(aolFallback.oauth, null);
    assert.ok(aolFallback.oauthBlockedReason);
    assertPlanCardsAndInvariants(aolFallback);
  });

  it('plans iCloud and Fastmail app-password onboarding with Vault capture and binding approval', async () => {
    const icloud = await mail_setup_plan('alice@icloud.com', { discoverFn });
    assert.equal(icloud.ok, true);
    assert.equal(icloud.providerId, 'icloud');
    assert.equal(icloud.authMode, 'app_password');
    assert.equal(icloud.oauth, null);
    assert.deepEqual(icloud.tcpEndpoints, [
      { host: 'imap.mail.me.com', port: 993, starttls: false },
      { host: 'smtp.mail.me.com', port: 587, starttls: true },
    ]);
    assert.ok(icloud.steps.some((s) => s.securityUrl === 'https://account.apple.com'));
    assertPlanCardsAndInvariants(icloud);

    const fastmail = await mail_setup_plan('alice@fastmail.com', { discoverFn });
    assert.equal(fastmail.ok, true);
    assert.equal(fastmail.providerId, 'fastmail');
    assert.equal(fastmail.authMode, 'app_password');
    assert.equal(fastmail.oauth, null);
    assert.deepEqual(fastmail.tcpEndpoints, [
      { host: 'imap.fastmail.com', port: 993, starttls: false },
      { host: 'smtp.fastmail.com', port: 465, starttls: false },
    ]);
    assertPlanCardsAndInvariants(fastmail);
  });

  it('returns clean proton_unsupported_v1 plan for Proton Mail', async () => {
    const proton = await mail_setup_plan('alice@proton.me', { discoverFn });
    assert.equal(proton.ok, false);
    assert.equal(proton.supported, false);
    assert.equal(proton.providerId, 'proton');
    assert.equal(proton.errorCode, 'proton_unsupported_v1');
    assert.deepEqual([...collectCardTypes(proton)], ['Question']);
    assertPlanCardsAndInvariants(proton);
  });

  it('plans self-hosted domains via DNS SRV (including port 2525) and manual fallback', async () => {
    const srvPlan = await mail_setup_plan('alice@selfhosted.test', {
      discoverFn,
      dns: {
        resolveMx: async () => ({ records: [] }),
        resolveSrv: async (name) => {
          if (name === '_imaps._tcp.selfhosted.test') {
            return { records: [{ priority: 0, weight: 1, port: 993, host: 'mail.selfhosted.test' }] };
          }
          if (name === '_submission._tcp.selfhosted.test') {
            return { records: [{ priority: 0, weight: 1, port: 2525, host: 'smtp.selfhosted.test' }] };
          }
          return { records: [] };
        },
      },
    });
    assert.equal(srvPlan.ok, true);
    assert.equal(srvPlan.source, 'dns_srv');
    assert.equal(srvPlan.authMode, 'app_password');
    assert.equal(srvPlan.manualRequired, false);
    assert.deepEqual(srvPlan.tcpEndpoints, [
      { host: 'mail.selfhosted.test', port: 993, starttls: false },
      { host: 'smtp.selfhosted.test', port: 2525, starttls: true },
    ]);
    assertPlanCardsAndInvariants(srvPlan);

    const manualPlan = await mail_setup_plan('alice@manual-only.test', {
      discoverFn,
      dns: { resolveMx: async () => ({ records: [] }), resolveSrv: async () => ({ records: [] }) },
    });
    assert.equal(manualPlan.ok, true);
    assert.equal(manualPlan.source, 'manual');
    assert.equal(manualPlan.manualRequired, true);
    assert.ok(manualPlan.steps.some((s) => s.id === 'confirm_manual_servers' && s.cardTypes.includes('Question')));
    assertPlanCardsAndInvariants(manualPlan);

    // HTTPS autoconfig self-hosted domain.
    const httpsPlan = await mail_setup_plan('alice@acme-self.test', {
      discoverFn,
      fetchFn: async () => ({
        ok: true,
        text: async () => `<?xml version="1.0"?>
          <clientConfig version="1.1">
            <emailProvider id="acme-self.test">
              <displayName>Acme Self-Hosted</displayName>
              <incomingServer type="imap">
                <hostname>imap.acme-self.test</hostname>
                <port>993</port>
                <socketType>SSL</socketType>
                <authentication>password-cleartext</authentication>
              </incomingServer>
              <outgoingServer type="smtp">
                <hostname>smtp.acme-self.test</hostname>
                <port>587</port>
                <socketType>STARTTLS</socketType>
                <authentication>password-cleartext</authentication>
              </outgoingServer>
            </emailProvider>
          </clientConfig>`,
      }),
    });
    assert.equal(httpsPlan.ok, true);
    assert.equal(httpsPlan.source, 'https_autoconfig');
    assert.equal(httpsPlan.manualRequired, false);
    assert.deepEqual(httpsPlan.tcpEndpoints, [
      { host: 'imap.acme-self.test', port: 993, starttls: false },
      { host: 'smtp.acme-self.test', port: 587, starttls: true },
    ]);
    assertPlanCardsAndInvariants(httpsPlan);

    // Invalid email returns safe Question plan.
    const invalid = await mail_setup_plan('not-an-email', { discoverFn });
    assert.equal(invalid.ok, false);
    assert.equal(invalid.errorCode, 'invalid_email');
    assertPlanCardsAndInvariants(invalid);

    // Unsupported port discovered via SRV is rejected upfront.
    await assert.rejects(
      () =>
        mail_setup_plan('alice@badport.test', {
          discoverFn,
          dns: {
            resolveMx: async () => ({ records: [] }),
            resolveSrv: async (name) => {
              if (name === '_imaps._tcp.badport.test') {
                return { records: [{ priority: 0, weight: 1, port: 993, host: 'imap.badport.test' }] };
              }
              if (name === '_submission._tcp.badport.test') {
                return { records: [{ priority: 0, weight: 1, port: 2526, host: 'smtp.badport.test' }] };
              }
              return { records: [] };
            },
          },
        }),
      { code: 'UNSUPPORTED_PORT' },
    );
  });
});
