import { createHash, randomBytes } from 'node:crypto';

/**
 * Strictly registered runtime card types permitted for Mail account setup and
 * auth guidance (docs/MAIL.md §3.6, docs/runtime-card-types.json).
 * Zero unregistered card types may ever be emitted.
 */
export const REGISTERED_MAIL_SETUP_CARDS = Object.freeze([
  'popup_browser_region',
  'owner_handoff_click',
  'owner_handoff_input',
  'vault_secret_request',
  'credential_secret_capture',
  'app_binding_permission',
  'Question',
]);

export const REGISTERED_MAIL_RUNTIME_CARDS = Object.freeze([
  ...REGISTERED_MAIL_SETUP_CARDS,
  'vault_unlock',
]);

const SETUP_CARD_SET = new Set(REGISTERED_MAIL_SETUP_CARDS);
const RUNTIME_CARD_SET = new Set(REGISTERED_MAIL_RUNTIME_CARDS);

const ALLOWED_MAIL_PORTS = new Set([143, 465, 587, 993, 2525]);

const CONSUMER_MICROSOFT_DOMAINS = new Set([
  'outlook.com',
  'hotmail.com',
  'live.com',
  'msn.com',
  'outlook.es',
  'hotmail.es',
  'live.co.uk',
  'hotmail.co.uk',
]);

const PROTON_DOMAINS = new Set(['proton.me', 'protonmail.com', 'pm.me']);

/**
 * Verified OAuth 2.0 provider contracts from docs/MAIL.md §4.6.
 *
 * Invariant: Chariox Cloud NEVER hosts an OAuth callback endpoint and NEVER
 * receives an authorization code, refresh token, or access token. Client IDs
 * are read from kernel env/config (`clientIdEnv`), never hardcoded secrets.
 */
export const OAUTH_PROVIDER_CONTRACTS = Object.freeze({
  microsoft: Object.freeze({
    providerId: 'microsoft',
    displayName: 'Outlook / Microsoft 365',
    authEndpoint: 'https://login.microsoftonline.com/common/oauth2/v2.0/authorize',
    tokenEndpoint: 'https://login.microsoftonline.com/common/oauth2/v2.0/token',
    scopes: Object.freeze([
      'openid',
      'profile',
      'email',
      'offline_access',
      'https://outlook.office.com/IMAP.AccessAsUser.All',
      'https://outlook.office.com/SMTP.Send',
    ]),
    clientIdEnv: 'CHARIOX_OAUTH_MICROSOFT_CLIENT_ID',
    pkceMethod: 'S256',
    publicClient: true,
    redirectContract: Object.freeze({
      mode: 'loopback_localhost',
      template: 'http://localhost:<ephemeral>/oauth/callback',
      kernelOwned: true,
    }),
    extraAuthParams: Object.freeze({ prompt: 'select_account' }),
  }),
  google: Object.freeze({
    providerId: 'google',
    displayName: 'Gmail / Google Workspace',
    authEndpoint: 'https://accounts.google.com/o/oauth2/v2/auth',
    tokenEndpoint: 'https://oauth2.googleapis.com/token',
    scopes: Object.freeze(['https://mail.google.com/']),
    clientIdEnv: 'CHARIOX_OAUTH_GOOGLE_CLIENT_ID',
    pkceMethod: 'S256',
    publicClient: true,
    unverifiedAppWarning: true,
    fallbackAuth: 'app_password',
    redirectContract: Object.freeze({
      mode: 'loopback_ip',
      template: 'http://127.0.0.1:<ephemeral>/oauth/callback',
      kernelOwned: true,
    }),
    extraAuthParams: Object.freeze({
      access_type: 'offline',
      prompt: 'consent',
    }),
  }),
  yahoo: Object.freeze({
    providerId: 'yahoo',
    displayName: 'Yahoo Mail',
    authEndpoint: 'https://api.login.yahoo.com/oauth2/request_auth',
    tokenEndpoint: 'https://api.login.yahoo.com/oauth2/get_token',
    scopes: Object.freeze(['mail-w']),
    clientIdEnv: 'CHARIOX_OAUTH_YAHOO_CLIENT_ID',
    pkceMethod: 'S256',
    publicClient: true,
    fallbackAuth: 'app_password',
    redirectContract: Object.freeze({
      mode: 'custom_scheme_or_fixed_loopback',
      customScheme: 'com.chariox.mail://oauth2redirect',
      fixedLoopback: 'http://127.0.0.1:43188/oauth/callback',
      kernelOwned: true,
    }),
    extraAuthParams: Object.freeze({}),
  }),
  aol: Object.freeze({
    providerId: 'aol',
    displayName: 'AOL Mail',
    authEndpoint: 'https://api.login.aol.com/oauth2/request_auth',
    tokenEndpoint: 'https://api.login.aol.com/oauth2/get_token',
    scopes: Object.freeze(['mail-w']),
    clientIdEnv: 'CHARIOX_OAUTH_YAHOO_CLIENT_ID',
    pkceMethod: 'S256',
    publicClient: true,
    fallbackAuth: 'app_password',
    redirectContract: Object.freeze({
      mode: 'custom_scheme_or_fixed_loopback',
      customScheme: 'com.chariox.mail://oauth2redirect',
      fixedLoopback: 'http://127.0.0.1:43188/oauth/callback',
      kernelOwned: true,
    }),
    extraAuthParams: Object.freeze({}),
  }),
});

const APP_PASSWORD_SECURITY_URLS = Object.freeze({
  google: 'https://myaccount.google.com/apppasswords',
  icloud: 'https://account.apple.com',
  fastmail: 'https://app.fastmail.com/settings/security/apps',
  yahoo: 'https://login.yahoo.com/myaccount/security/app-password',
  aol: 'https://login.aol.com/myaccount/security/app-password',
  zoho: 'https://accounts.zoho.com/home#security/security_pwd',
  gmx: 'https://www.gmx.com',
  webde: 'https://web.de',
});

// ---------------------------------------------------------------------------
// RFC 7636 PKCE (S256) & RFC 8252 kernel-owned redirect helpers
// ---------------------------------------------------------------------------

/**
 * Computes RFC 7636 `S256` code challenge:
 * `BASE64URL-ENCODE(SHA256(ASCII(code_verifier)))` without padding.
 */
export function computePkceS256Challenge(codeVerifier) {
  if (typeof codeVerifier !== 'string' || codeVerifier.length < 43 || codeVerifier.length > 128) {
    throw Object.assign(new Error('PKCE code_verifier must be 43–128 characters'), {
      code: 'INVALID_PKCE_VERIFIER',
    });
  }
  return createHash('sha256').update(codeVerifier, 'ascii').digest('base64url');
}

/**
 * Generates an RFC 7636 PKCE (`S256`) verifier, challenge, and random `state`.
 */
export function generatePkcePair() {
  const codeVerifier = randomBytes(32).toString('base64url');
  const codeChallenge = computePkceS256Challenge(codeVerifier);
  const state = randomBytes(24).toString('base64url');
  return {
    codeVerifier,
    codeChallenge,
    codeChallengeMethod: 'S256',
    state,
  };
}

/**
 * Validates that a redirect URI is strictly kernel-local (RFC 8252 loopback
 * `127.0.0.1` / `::1` / `localhost` or `com.chariox.*` custom scheme).
 * Rejects any remote HTTP/HTTPS redirect URI (including Cloud callbacks).
 */
export function validateKernelRedirectUri(uri) {
  let parsed;
  try {
    parsed = new URL(uri);
  } catch {
    throw Object.assign(new Error('Invalid OAuth redirect URI'), { code: 'redirect_rejected' });
  }
  if (parsed.protocol === 'http:') {
    const host = parsed.hostname.toLowerCase();
    const isLoopback = host === '127.0.0.1' || host === 'localhost' || host === '[::1]' || host === '::1';
    if (!isLoopback || parsed.username || parsed.password) {
      throw Object.assign(
        new Error('OAuth HTTP redirect URI must target local loopback without embedded credentials'),
        { code: 'redirect_rejected' },
      );
    }
    return parsed;
  }
  if (parsed.protocol === 'https:') {
    throw Object.assign(
      new Error('Remote HTTPS OAuth redirect URIs are forbidden; callbacks must stay kernel-local'),
      { code: 'redirect_rejected' },
    );
  }
  if (parsed.protocol.startsWith('com.chariox.')) {
    return parsed;
  }
  throw Object.assign(
    new Error('OAuth redirect URI must be local loopback or a kernel-owned custom scheme'),
    { code: 'redirect_rejected' },
  );
}

/**
 * Builds a validated OAuth 2.0 PKCE (`S256`) authorization URL.
 */
export function buildOAuthAuthorizationUrl({
  providerId,
  authEndpoint,
  clientId,
  redirectUri,
  scopes,
  codeChallenge,
  state,
  loginHint = null,
  extraAuthParams = null,
}) {
  const preset = providerId ? OAUTH_PROVIDER_CONTRACTS[providerId] : null;
  const endpoint = authEndpoint || preset?.authEndpoint;
  if (!endpoint) {
    throw Object.assign(new Error('Missing OAuth authorization endpoint'), { code: 'provider_error' });
  }
  if (!clientId || !String(clientId).trim()) {
    throw Object.assign(new Error('Missing OAuth client ID'), { code: 'client_not_configured' });
  }
  validateKernelRedirectUri(redirectUri);

  const url = new URL(endpoint);
  if (url.protocol !== 'https:') {
    throw Object.assign(new Error('OAuth authorization endpoint must use HTTPS'), {
      code: 'cert_untrusted',
    });
  }
  url.searchParams.set('response_type', 'code');
  url.searchParams.set('client_id', String(clientId).trim());
  url.searchParams.set('redirect_uri', redirectUri);
  const scopeList = scopes ?? preset?.scopes ?? [];
  if (scopeList.length > 0) {
    url.searchParams.set('scope', scopeList.join(' '));
  }
  url.searchParams.set('state', state);
  url.searchParams.set('code_challenge', codeChallenge);
  url.searchParams.set('code_challenge_method', 'S256');
  if (loginHint && String(loginHint).trim()) {
    url.searchParams.set('login_hint', String(loginHint).trim());
  }
  const extras = { ...(preset?.extraAuthParams ?? {}), ...(extraAuthParams ?? {}) };
  for (const [k, v] of Object.entries(extras)) {
    url.searchParams.set(k, String(v));
  }
  return url.toString();
}

/**
 * Protocol-compatible OAuth token exchange helper (mirrors `kernel/app_oauth.rs`
 * for local drill/test verification; in production, token exchange and Vault
 * storage run exclusively inside the kernel process).
 */
export async function exchangeOAuthCode({
  tokenEndpoint,
  clientId,
  clientSecret = null,
  redirectUri,
  code,
  codeVerifier,
  providerId = null,
  fetchFn = globalThis.fetch,
  nowMs = () => Date.now(),
}) {
  validateKernelRedirectUri(redirectUri);
  const params = new URLSearchParams({
    grant_type: 'authorization_code',
    code,
    redirect_uri: redirectUri,
    client_id: clientId,
    code_verifier: codeVerifier,
  });
  if (clientSecret) params.set('client_secret', clientSecret);
  return await postOAuthTokenForm({ tokenEndpoint, params, providerId, fetchFn, nowMs });
}

/**
 * Protocol-compatible OAuth refresh-token renewal helper (mirrors
 * `kernel/app_oauth.rs` for local drill/test verification).
 */
export async function refreshOAuthToken({
  tokenEndpoint,
  clientId,
  clientSecret = null,
  refreshToken,
  scopes = [],
  providerId = null,
  fetchFn = globalThis.fetch,
  nowMs = () => Date.now(),
}) {
  if (!refreshToken || !String(refreshToken).trim()) {
    throw createTypedOAuthError('reauth_required', providerId);
  }
  const params = new URLSearchParams({
    grant_type: 'refresh_token',
    refresh_token: refreshToken,
    client_id: clientId,
  });
  if (scopes.length > 0) params.set('scope', scopes.join(' '));
  if (clientSecret) params.set('client_secret', clientSecret);
  return await postOAuthTokenForm({ tokenEndpoint, params, providerId, fetchFn, nowMs });
}

async function postOAuthTokenForm({ tokenEndpoint, params, providerId, fetchFn, nowMs }) {
  let res;
  try {
    res = await fetchFn(tokenEndpoint, {
      method: 'POST',
      headers: {
        'content-type': 'application/x-www-form-urlencoded',
        accept: 'application/json',
      },
      body: params.toString(),
    });
  } catch (err) {
    const raw = String(err?.message || err || '').toLowerCase();
    if (isCertErrorText(raw)) {
      throw createTypedOAuthError('cert_untrusted', providerId);
    }
    throw createTypedOAuthError('network_error', providerId);
  }

  let payload = null;
  try {
    payload = await res.json();
  } catch {
    payload = null;
  }

  if (!res.ok) {
    const classified = classifyOAuthTokenErrorPayload(payload, providerId);
    throw createTypedOAuthError(classified, providerId);
  }

  if (!payload || typeof payload.access_token !== 'string' || !payload.access_token.trim()) {
    throw createTypedOAuthError('provider_error', providerId);
  }

  const expiresInSecs = Number.isFinite(Number(payload.expires_in))
    ? Number(payload.expires_in)
    : 3600;
  return {
    accessToken: payload.access_token,
    refreshToken:
      typeof payload.refresh_token === 'string' && payload.refresh_token.trim()
        ? payload.refresh_token
        : null,
    tokenType: payload.token_type || 'Bearer',
    expiresAtMs: nowMs() + expiresInSecs * 1000,
    scope: payload.scope || null,
  };
}

function classifyOAuthTokenErrorPayload(payload, _providerId) {
  const errCode = String(payload?.error || '').trim().toLowerCase();
  const desc = String(payload?.error_description || '').trim().toLowerCase();
  if (isTenantImapBlockText(`${errCode} ${desc}`)) {
    return 'imap_disabled_by_tenant';
  }
  if (
    errCode === 'invalid_grant' ||
    errCode === 'interaction_required' ||
    errCode === 'login_required' ||
    errCode === 'consent_required' ||
    errCode === 'reauth_required' ||
    desc.includes('aadsts50173') ||
    desc.includes('aadsts700082') ||
    desc.includes('aadsts70000') ||
    desc.includes('expired or revoked')
  ) {
    return 'reauth_required';
  }
  return 'provider_error';
}

function createTypedOAuthError(code, providerId) {
  const guidance = classifyMailAuthError({ code }, { providerId, authKind: 'oauth2' });
  const err = new Error(guidance.title);
  err.code = code;
  err.providerId = providerId;
  err.guidance = guidance;
  return err;
}

/**
 * Single-flight in-memory OAuth access-token refresh coordinator mirroring
 * `OAuthTokenManager` in `kernel/app_oauth.rs` so concurrent callers share one
 * refresh request and never race token rotations.
 */
export class SingleFlightOAuthRefresher {
  constructor({ fetchFn = globalThis.fetch, nowMs = () => Date.now(), skewMs = 60_000 } = {}) {
    this.fetchFn = fetchFn;
    this.nowMs = nowMs;
    this.skewMs = skewMs;
    this.inflight = new Map();
  }

  async getValidAccessToken(key, state) {
    const now = this.nowMs();
    if (state.accessToken && state.expiresAtMs > now + this.skewMs) {
      return { accessToken: state.accessToken, refreshed: false };
    }
    if (this.inflight.has(key)) {
      return await this.inflight.get(key);
    }
    const promise = (async () => {
      const next = await refreshOAuthToken({
        tokenEndpoint: state.tokenEndpoint,
        clientId: state.clientId,
        clientSecret: state.clientSecret || null,
        refreshToken: state.refreshToken,
        scopes: state.scopes || [],
        providerId: state.providerId || null,
        fetchFn: this.fetchFn,
        nowMs: this.nowMs,
      });
      state.accessToken = next.accessToken;
      state.expiresAtMs = next.expiresAtMs;
      if (next.refreshToken) {
        state.refreshToken = next.refreshToken;
      }
      return { accessToken: state.accessToken, refreshed: true };
    })().finally(() => {
      this.inflight.delete(key);
    });
    this.inflight.set(key, promise);
    return await promise;
  }
}

// ---------------------------------------------------------------------------
// Provider Sign-in Error Translator -> Safe Structured UI Guidance
// ---------------------------------------------------------------------------

function collectErrorSignals(error) {
  if (!error) return { code: '', haystack: '' };
  if (typeof error === 'string') {
    return { code: error.trim().toLowerCase(), haystack: error.toLowerCase() };
  }
  const code = String(error.code || error.errorCode || error.error || '')
    .trim()
    .toLowerCase();
  const parts = [
    code,
    error.responseStatus,
    error.serverResponseCode,
    error.responseText,
    error.response,
    error.message,
    error.error_description,
    error.reason,
  ]
    .filter((v) => v != null && v !== '')
    .map((v) => String(v).toLowerCase());
  return { code, haystack: parts.join(' ') };
}

function isTenantImapBlockText(text) {
  return (
    text.includes('imap_disabled_by_tenant') ||
    text.includes('user is authenticated but not connected') ||
    text.includes('imap is disabled') ||
    text.includes('smtpclientauthentication is disabled') ||
    text.includes('authenticated smtp is disabled') ||
    text.includes('aadsts65001') ||
    text.includes('aadsts53003') ||
    text.includes('aadsts50105') ||
    text.includes('admin_consent_required') ||
    text.includes('admin consent') ||
    text.includes('admin approval') ||
    text.includes('protocol disabled') ||
    text.includes('disabled by your organization')
  );
}

function isCertErrorText(text) {
  return (
    text.includes('cert_untrusted') ||
    text.includes('tls_handshake_failed') ||
    text.includes('unknown issuer') ||
    text.includes('self signed') ||
    text.includes('self-signed') ||
    text.includes('unable_to_verify') ||
    text.includes('invalid peer certificate') ||
    text.includes('bad certificate') ||
    text.includes('hostname mismatch') ||
    text.includes('cert_has_expired') ||
    text.includes('depth_zero_self_signed_cert') ||
    text.includes('err_tls_cert') ||
    text.includes('webpki')
  );
}

function isReauthErrorText(code, text, authKind) {
  if (
    code === 'reauth_required' ||
    code === 'invalid_grant' ||
    code === 'interaction_required' ||
    code === 'login_required' ||
    code === 'consent_required' ||
    code === 'token_revoked'
  ) {
    return true;
  }
  if (
    text.includes('invalid_grant') ||
    text.includes('aadsts50173') ||
    text.includes('aadsts700082') ||
    text.includes('aadsts70000') ||
    text.includes('expired or revoked') ||
    text.includes('token has been expired') ||
    text.includes('xoauth2') ||
    text.includes('oauthbearer')
  ) {
    return true;
  }
  if (
    authKind === 'oauth2' &&
    (code === 'eauth' ||
      text.includes('authenticationfailed') ||
      text.includes('authentication failed') ||
      text.includes('invalid credentials') ||
      text.includes('535 '))
  ) {
    return true;
  }
  return false;
}

function isAppPasswordErrorText(code, text, authKind) {
  if (code === 'app_password_required' || code === 'application_specific_password_required') {
    return true;
  }
  if (
    text.includes('application-specific password') ||
    text.includes('app-specific password') ||
    text.includes('app password') ||
    text.includes('web login required') ||
    text.includes('please log in via your web browser') ||
    text.includes('pop3/imap') ||
    text.includes('imap access is disabled for your account')
  ) {
    return true;
  }
  if (
    authKind !== 'oauth2' &&
    (code === 'eauth' ||
      text.includes('authenticationfailed') ||
      text.includes('authentication failed') ||
      text.includes('invalid credentials') ||
      text.includes('535 '))
  ) {
    return true;
  }
  return false;
}

function providerAppPasswordHint(providerId) {
  switch (providerId) {
    case 'icloud':
      return 'Generate an app-specific password under Sign-In and Security on account.apple.com.';
    case 'fastmail':
      return 'Create a Mail (IMAP/SMTP) app password in Fastmail Settings -> Privacy & Security -> Integrations.';
    case 'google':
      return 'Turn on 2-Step Verification in your Google Account and create an App Password for Mail.';
    case 'yahoo':
    case 'aol':
      return 'Open Account Security in your provider settings and generate a Mail app password.';
    case 'gmx':
    case 'webde':
      return 'Enable POP3/IMAP access in your webmail settings and enter your account or app password.';
    case 'zoho':
      return 'Generate an App-Specific Password in Zoho Accounts -> Security.';
    default:
      return 'Generate an app-specific password in your mail provider’s security settings and store it in Chariox Vault.';
  }
}

/**
 * Translates raw IMAP/SMTP auth failures and kernel OAuth error codes into
 * safe, clear, structured UI guidance panels (docs/MAIL.md §3.6 & §4.6).
 *
 * Strictly guarantees:
 * - Zero raw IMAP/SMTP/OAuth error dumps, stack traces, or tokens in output.
 * - Zero unregistered runtime card types.
 */
export function classifyMailAuthError(error, context = {}) {
  const providerId = context.providerId || error?.providerId || null;
  const authKind = context.authKind || null;
  const email = typeof context.email === 'string' ? context.email.trim().toLowerCase() : '';
  const domain = email.includes('@') ? email.slice(email.lastIndexOf('@') + 1) : '';
  const { code, haystack } = collectErrorSignals(error);

  if (
    code === 'proton_unsupported_v1' ||
    (error?.unsupportedV1 && providerId === 'proton') ||
    PROTON_DOMAINS.has(domain)
  ) {
    return {
      code: 'proton_unsupported_v1',
      severity: 'info',
      surface: 'in_app_banner',
      providerId: 'proton',
      title: 'Proton Mail is not supported in v1',
      summary:
        'Proton Mail requires Proton Mail Bridge running locally and is out of scope for Chariox Mail v1.',
      steps: [
        'Use another IMAP/SMTP or OAuth-supported email account in Chariox Mail v1.',
      ],
      actions: [{ id: 'switch_account', label: 'Add another account' }],
      agentCard: {
        cardType: 'Question',
        prompt:
          'Proton Mail requires Proton Mail Bridge and is not supported in Chariox Mail v1. Would you like to connect a different email account?',
        options: ['Add a different email account', 'Cancel setup'],
      },
      retryable: false,
    };
  }

  if (code === 'vault_locked' || haystack.includes('vault is locked') || haystack.includes('vault_locked')) {
    return {
      code: 'vault_locked',
      severity: 'info',
      surface: 'runtime_card',
      providerId,
      title: 'Unlock Chariox Vault to continue',
      summary:
        'Your mail credentials stay encrypted inside the Chariox Vault. Unlock the Vault to sync or send mail.',
      steps: ['Unlock the Chariox Vault when prompted to resume automatically.'],
      actions: [{ id: 'unlock_vault', label: 'Unlock Vault' }],
      agentCard: {
        cardType: 'vault_unlock',
      },
      retryable: true,
    };
  }

  if (isTenantImapBlockText(haystack)) {
    return {
      code: 'imap_disabled_by_tenant',
      severity: 'warning',
      surface: 'in_app_banner',
      providerId: providerId || 'microsoft',
      title: 'IMAP access is disabled by your organization',
      summary:
        'Your organization’s administrator has disabled IMAP/SMTP client access or requires admin approval before third-party mail apps can connect to this mailbox.',
      steps: [
        'Ask your IT administrator to enable Authenticated IMAP and SMTP (or grant admin consent) for your mailbox.',
        'Once enabled, select Try again, or connect a different email account.',
      ],
      actions: [
        { id: 'retry_connection', label: 'Try again' },
        { id: 'switch_account', label: 'Use another account' },
      ],
      agentCard: {
        cardType: 'Question',
        prompt:
          'Your organization currently blocks IMAP/SMTP client access or requires admin approval for this Microsoft 365 mailbox. How would you like to proceed?',
        options: [
          'I will ask my administrator and try again later',
          'Connect a different email account instead',
        ],
      },
      retryable: false,
    };
  }

  if (isCertErrorText(haystack)) {
    return {
      code: 'cert_untrusted',
      severity: 'error',
      surface: 'in_app_banner',
      providerId,
      title: 'Mail server certificate could not be verified',
      summary:
        'Chariox could not verify the mail server’s TLS certificate and stopped before sending your credentials.',
      steps: [
        'Verify that the IMAP and SMTP server hostnames match your mail provider’s official TLS settings.',
        'Check whether a corporate proxy or self-signed server certificate is intercepting the connection.',
      ],
      actions: [
        { id: 'edit_server_settings', label: 'Check server settings' },
        { id: 'retry_connection', label: 'Try again' },
      ],
      agentCard: {
        cardType: 'Question',
        prompt:
          'The mail server’s TLS certificate could not be verified. Chariox did not send your credentials. How would you like to proceed?',
        options: ['Review server hostname and settings', 'Cancel setup'],
      },
      retryable: false,
    };
  }

  if (isReauthErrorText(code, haystack, authKind)) {
    return {
      code: 'reauth_required',
      severity: 'warning',
      surface: 'in_app_banner',
      providerId,
      title: 'Sign-in expired — reconnect account',
      summary:
        'Your provider sign-in session expired or was revoked. Reconnect your account to refresh access securely in Chariox Vault.',
      steps: [
        'Click Reconnect account to sign in again with your mail provider.',
        'Your messages and drafts stay intact while reconnecting.',
      ],
      actions: [{ id: 'reconnect_oauth', label: 'Reconnect account' }],
      agentCard: {
        cardType: 'popup_browser_region',
      },
      retryable: false,
    };
  }

  if (isAppPasswordErrorText(code, haystack, authKind)) {
    const providerHint = providerAppPasswordHint(providerId);
    return {
      code: 'app_password_required',
      severity: 'warning',
      surface: 'in_app_banner',
      providerId,
      title: 'App password required',
      summary:
        'Your mail provider requires an app-specific password (or updated mail password) to connect over IMAP and SMTP.',
      steps: [
        providerHint,
        'Enter the generated app password into the redacted Chariox Vault prompt; it is never stored in Mail or shown to agents.',
      ],
      actions: [{ id: 'enter_app_password', label: 'Enter app password' }],
      agentCard: {
        cardType: 'vault_secret_request',
      },
      retryable: false,
    };
  }

  return {
    code: 'auth_failed',
    severity: 'error',
    surface: 'in_app_banner',
    providerId,
    title: 'Could not sign in to mail account',
    summary:
      'Chariox could not authenticate with the mail server. Check your account settings and try signing in again.',
    steps: [
      'Verify your email address and server settings.',
      'Retry sign-in or update the credential stored in Chariox Vault.',
    ],
    actions: [
      { id: 'retry_connection', label: 'Try again' },
      { id: 'edit_server_settings', label: 'Check server settings' },
    ],
    agentCard: {
      cardType: 'Question',
      prompt: 'Chariox could not sign in to this mail account. Would you like to check server settings or retry?',
      options: ['Check server settings', 'Try again', 'Cancel'],
    },
    retryable: true,
  };
}

// ---------------------------------------------------------------------------
// Agent-Driven Onboarding Orchestrator (`mail_setup_plan`)
// ---------------------------------------------------------------------------

async function defaultDiscover(email, deps) {
  const { discoverMailConfig } = await import('./autoconfig.mjs');
  return await discoverMailConfig(email, deps);
}

function buildTcpEndpoints(imap, smtp) {
  if (!imap || !smtp) return [];
  return [
    { host: imap.host, port: imap.port, starttls: Boolean(imap.starttls) },
    { host: smtp.host, port: smtp.port, starttls: Boolean(smtp.starttls) },
  ];
}

function buildAppPasswordSteps({ email, providerId, displayName, imap, smtp, securityUrl, manualRequired = false }) {
  const steps = [];
  if (manualRequired) {
    steps.push({
      id: 'confirm_manual_servers',
      kind: 'confirm_settings',
      title: 'Confirm IMAP and SMTP server settings',
      description:
        'Automatic discovery did not find published server settings. Confirm the IMAP and SMTP hostnames, allowed ports (143, 465, 587, 993, 2525), and TLS mode.',
      cardTypes: ['Question'],
      suggestedImap: imap,
      suggestedSmtp: smtp,
    });
  }
  if (securityUrl) {
    steps.push({
      id: 'generate_app_password_browser',
      kind: 'browser_assisted_secret',
      title: `Create an app password for ${displayName}`,
      description: `Open ${securityUrl} in the kernel browser, hand off sign-in/2FA to the owner, and capture the generated app password straight into Chariox Vault (or accept manual redacted entry).`,
      securityUrl,
      cardTypes: [
        'popup_browser_region',
        'owner_handoff_click',
        'owner_handoff_input',
        'credential_secret_capture',
        'vault_secret_request',
      ],
    });
  } else {
    steps.push({
      id: 'collect_vault_secret',
      kind: 'vault_secret',
      title: `Store ${displayName} password in Chariox Vault`,
      description:
        'Prompt the owner for the account or app-specific password via a redacted Vault secret request. Plaintext credentials never enter agent context or Mail SQLite.',
      cardTypes: ['vault_secret_request'],
    });
  }
  steps.push({
    id: 'owner_approve_binding',
    kind: 'bind_account',
    title: 'Approve Mail account binding',
    description: `Ask the owner to bind the Vault credential for ${email} to com.chariox.mail for the exact IMAP/SMTP endpoints.`,
    authKind: 'secret',
    tcpEndpoints: buildTcpEndpoints(imap, smtp),
    cardTypes: ['app_binding_permission'],
  });
  steps.push({
    id: 'register_and_verify',
    kind: 'verify_sync',
    title: 'Verify connection and start initial sync',
    description:
      'Register account metadata in Mail SQLite and verify IMAP/SMTP authentication over TLS via kernel tcp.bind_account.',
    cardTypes: [],
  });
  return steps;
}

function buildOAuthSteps({
  email,
  providerId,
  displayName,
  imap,
  smtp,
  contract,
  isM365Tenant = false,
  unverifiedWarning = false,
  portalFallbackGate = false,
}) {
  const steps = [
    {
      id: 'kernel_oauth_pkce_authorize',
      kind: 'oauth_authorize',
      title: `Sign in to ${displayName} via kernel-local OAuth`,
      description: unverifiedWarning
        ? 'Kernel starts an RFC 8252 ephemeral loopback PKCE (S256) listener and opens Google sign-in in the kernel browser. The owner completes login, 2FA, and the unverified-app warning screen on live browser cards.'
        : portalFallbackGate
          ? 'Kernel starts the verified kernel-owned redirect (custom scheme or fixed loopback) with PKCE (S256) in the kernel browser; if the provider portal rejects kernel-local redirects, fall back cleanly to the app-password flow.'
          : 'Kernel starts an RFC 8252 loopback PKCE (S256) listener and opens provider sign-in in the kernel browser; login, 2FA, and consent run on live browser cards.',
      providerId,
      oauthContract: contract,
      loginHint: email,
      cardTypes: ['popup_browser_region', 'owner_handoff_click', 'owner_handoff_input'],
    },
  ];

  if (providerId === 'microsoft') {
    steps.push({
      id: 'handle_m365_tenant_policy',
      kind: 'conditional_guidance',
      title: isM365Tenant
        ? 'Check Microsoft 365 organization IMAP policy'
        : 'Handle tenant or consent blocks cleanly',
      description:
        'If Microsoft reports IMAP disabled by tenant or admin consent required, render the in-app guidance panel and ask the owner how to proceed with zero raw error dumps.',
      cardTypes: ['Question'],
      errorCode: 'imap_disabled_by_tenant',
    });
  }

  steps.push({
    id: 'owner_approve_binding',
    kind: 'bind_account',
    title: 'Approve OAuth account binding',
    description: `Kernel stores the OAuth refresh token exclusively in Chariox Vault and asks the owner to bind ${email} to com.chariox.mail via GrantAppAccount.`,
    authKind: 'oauth2',
    tcpEndpoints: buildTcpEndpoints(imap, smtp),
    cardTypes: ['app_binding_permission'],
  });

  steps.push({
    id: 'register_and_verify',
    kind: 'verify_sync',
    title: 'Verify XOAUTH2 connection and start sync',
    description:
      'Register account metadata in Mail SQLite and verify IMAP/SMTP XOAUTH2 authentication through kernel tcp.bind_account.',
    cardTypes: [],
  });

  return steps;
}

/**
 * Verifies every `cardType` / `cardTypes` reference inside a setup plan or
 * guidance object belongs strictly to the registered runtime card registry.
 */
export function collectCardTypes(value, out = new Set()) {
  if (!value || typeof value !== 'object') return out;
  if (Array.isArray(value)) {
    for (const item of value) collectCardTypes(item, out);
    return out;
  }
  if (typeof value.cardType === 'string' && value.cardType) {
    out.add(value.cardType);
  }
  if (Array.isArray(value.cardTypes)) {
    for (const ct of value.cardTypes) {
      if (typeof ct === 'string' && ct) out.add(ct);
    }
  }
  for (const v of Object.values(value)) {
    if (v && typeof v === 'object') collectCardTypes(v, out);
  }
  return out;
}

export function assertOnlyRegisteredCardTypes(value, { allowVaultUnlock = false } = {}) {
  const allowed = allowVaultUnlock ? RUNTIME_CARD_SET : SETUP_CARD_SET;
  const used = collectCardTypes(value);
  for (const cardType of used) {
    if (!allowed.has(cardType)) {
      throw Object.assign(
        new Error(`Unregistered or disallowed card type in mail setup/guidance: ${cardType}`),
        { code: 'UNREGISTERED_CARD_TYPE', cardType },
      );
    }
  }
  return [...used];
}

/**
 * Agent-driven onboarding orchestrator (`mail_setup_plan`):
 * Runs `discoverMailConfig` for `email` and returns exact structured setup
 * steps for Microsoft (Outlook.com + M365), Yahoo/AOL, Google (unverified
 * loopback PKCE + app-password bridge), iCloud/Fastmail/GMX/WEB.DE/Zoho,
 * Proton (unsupported v1 guidance), or generic/self-hosted IMAP/SMTP.
 *
 * Strictly uses ONLY registered card types from `REGISTERED_MAIL_SETUP_CARDS`.
 */
export async function mailSetupPlan(
  email,
  {
    fetchFn = null,
    dns = null,
    discoverFn = null,
    preferredAuth = null,
    oauthPortalBlocked = false,
  } = {},
) {
  const discover = discoverFn || defaultDiscover;
  const discovery = await discover(email, { fetchFn, dns });

  if (discovery.source === 'invalid') {
    const plan = {
      ok: false,
      supported: false,
      email: String(email || '').trim().toLowerCase(),
      source: 'invalid',
      errorCode: 'invalid_email',
      guidance: {
        code: 'invalid_email',
        severity: 'warning',
        surface: 'in_app_banner',
        title: 'Enter a valid email address',
        summary: 'Please provide a complete email address such as name@example.com.',
        steps: ['Check the email address for typos and try again.'],
        actions: [{ id: 'edit_email', label: 'Edit email address' }],
        agentCard: {
          cardType: 'Question',
          prompt: 'That does not look like a complete email address. Which email address would you like to add?',
          options: ['Enter email address again', 'Cancel'],
        },
        retryable: true,
      },
      steps: [
        {
          id: 'ask_valid_email',
          kind: 'decision',
          title: 'Request a valid email address',
          description: 'Ask the owner for a valid email address before running autoconfig.',
          cardTypes: ['Question'],
        },
      ],
    };
    assertOnlyRegisteredCardTypes(plan);
    return plan;
  }

  const normalizedEmail = discovery.email || String(email || '').trim().toLowerCase();
  const domain = normalizedEmail.slice(normalizedEmail.lastIndexOf('@') + 1);

  // Proton Mail: explicitly out of v1 scope (docs/MAIL.md §9).
  if (discovery.unsupportedV1 && discovery.providerId === 'proton') {
    const guidance = classifyMailAuthError(
      { code: 'proton_unsupported_v1', unsupportedV1: true },
      { providerId: 'proton', email: normalizedEmail },
    );
    const plan = {
      ok: false,
      supported: false,
      email: normalizedEmail,
      providerId: 'proton',
      displayName: discovery.displayName || 'Proton Mail',
      source: discovery.source,
      errorCode: 'proton_unsupported_v1',
      guidance,
      steps: [
        {
          id: 'inform_proton_unsupported',
          kind: 'decision',
          title: guidance.title,
          description: guidance.summary,
          cardTypes: ['Question'],
        },
      ],
    };
    assertOnlyRegisteredCardTypes(plan);
    return plan;
  }

  const imap = discovery.found ? discovery.imap : discovery.suggestedImap;
  const smtp = discovery.found ? discovery.smtp : discovery.suggestedSmtp;

  if (imap && !ALLOWED_MAIL_PORTS.has(Number(imap.port))) {
    throw Object.assign(new Error(`Unsupported IMAP port ${imap.port}`), { code: 'UNSUPPORTED_PORT' });
  }
  if (smtp && !ALLOWED_MAIL_PORTS.has(Number(smtp.port))) {
    throw Object.assign(new Error(`Unsupported SMTP port ${smtp.port}`), { code: 'UNSUPPORTED_PORT' });
  }

  const providerId = discovery.providerId || 'generic';
  const displayName = discovery.displayName || domain;
  const oauthContract = OAUTH_PROVIDER_CONTRACTS[providerId] || null;
  const tcpEndpoints = buildTcpEndpoints(imap, smtp);

  // Microsoft (Outlook.com consumer + M365 custom domain): OAuth2 only.
  if (providerId === 'microsoft') {
    const isM365Tenant =
      discovery.source === 'autodiscover' ||
      discovery.source === 'mx_ispdb' ||
      !CONSUMER_MICROSOFT_DOMAINS.has(domain);
    const plan = {
      ok: true,
      supported: true,
      email: normalizedEmail,
      providerId: 'microsoft',
      displayName: isM365Tenant ? 'Microsoft 365 / Exchange' : displayName,
      isM365Tenant,
      source: discovery.source,
      authMode: 'oauth2',
      availableAuthModes: ['oauth2'],
      imap,
      smtp,
      tcpEndpoints,
      oauth: oauthContract,
      fallbackPlan: null,
      steps: buildOAuthSteps({
        email: normalizedEmail,
        providerId: 'microsoft',
        displayName: isM365Tenant ? 'Microsoft 365' : 'Outlook.com',
        imap,
        smtp,
        contract: oauthContract,
        isM365Tenant,
      }),
    };
    assertOnlyRegisteredCardTypes(plan);
    return plan;
  }

  // Google (Gmail + Google Workspace): unverified loopback PKCE + app-password bridge.
  if (providerId === 'google') {
    const useAppPassword = preferredAuth === 'app_password';
    const appPasswordSteps = buildAppPasswordSteps({
      email: normalizedEmail,
      providerId: 'google',
      displayName,
      imap,
      smtp,
      securityUrl: APP_PASSWORD_SECURITY_URLS.google,
    });
    const oauthSteps = buildOAuthSteps({
      email: normalizedEmail,
      providerId: 'google',
      displayName,
      imap,
      smtp,
      contract: oauthContract,
      unverifiedWarning: true,
    });
    const plan = {
      ok: true,
      supported: true,
      email: normalizedEmail,
      providerId: 'google',
      displayName,
      source: discovery.source,
      authMode: useAppPassword ? 'app_password' : 'oauth2',
      availableAuthModes: ['oauth2', 'app_password'],
      imap,
      smtp,
      tcpEndpoints,
      oauth: oauthContract,
      unverifiedAppWarning: true,
      steps: useAppPassword ? appPasswordSteps : oauthSteps,
      fallbackPlan: useAppPassword
        ? { authMode: 'oauth2', oauth: oauthContract, steps: oauthSteps }
        : {
            authMode: 'app_password',
            reason: 'Google app-password bridge for accounts outside the unverified-app test allowlist',
            steps: appPasswordSteps,
          },
    };
    assertOnlyRegisteredCardTypes(plan);
    return plan;
  }

  // Yahoo & AOL: kernel-owned custom-scheme/fixed-loopback OAuth2 + app-password fallback gate.
  if (providerId === 'yahoo' || providerId === 'aol') {
    const useAppPassword = preferredAuth === 'app_password' || Boolean(oauthPortalBlocked);
    const appPasswordSteps = buildAppPasswordSteps({
      email: normalizedEmail,
      providerId,
      displayName,
      imap,
      smtp,
      securityUrl: APP_PASSWORD_SECURITY_URLS[providerId],
    });
    const oauthSteps = buildOAuthSteps({
      email: normalizedEmail,
      providerId,
      displayName,
      imap,
      smtp,
      contract: oauthContract,
      portalFallbackGate: true,
    });
    const plan = {
      ok: true,
      supported: true,
      email: normalizedEmail,
      providerId,
      displayName,
      source: discovery.source,
      authMode: useAppPassword ? 'app_password' : 'oauth2',
      availableAuthModes: oauthPortalBlocked ? ['app_password'] : ['oauth2', 'app_password'],
      imap,
      smtp,
      tcpEndpoints,
      oauth: useAppPassword ? null : oauthContract,
      oauthBlockedReason: oauthPortalBlocked
        ? 'Provider developer portal rejected kernel-owned redirect; using app-password flow'
        : null,
      steps: useAppPassword ? appPasswordSteps : oauthSteps,
      fallbackPlan: useAppPassword
        ? null
        : {
            authMode: 'app_password',
            reason: 'Fallback gate if provider portal rejects kernel-owned redirects',
            steps: appPasswordSteps,
          },
    };
    assertOnlyRegisteredCardTypes(plan);
    return plan;
  }

  // App-password providers (iCloud, Fastmail, GMX, WEB.DE, Zoho) and generic/self-hosted IMAP/SMTP.
  const manualRequired = !discovery.found || discovery.source === 'manual';
  const plan = {
    ok: true,
    supported: true,
    email: normalizedEmail,
    providerId,
    displayName,
    source: discovery.source,
    authMode: 'app_password',
    availableAuthModes: ['app_password'],
    imap,
    smtp,
    tcpEndpoints,
    oauth: null,
    manualRequired,
    fallbackPlan: null,
    steps: buildAppPasswordSteps({
      email: normalizedEmail,
      providerId,
      displayName,
      imap,
      smtp,
      securityUrl: APP_PASSWORD_SECURITY_URLS[providerId] || null,
      manualRequired,
    }),
  };
  assertOnlyRegisteredCardTypes(plan);
  return plan;
}

export const mail_setup_plan = mailSetupPlan;
