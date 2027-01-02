// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/**
 * Settings & Account Setup Wizard Component
 * Covers: ACC-03..ACC-08, ACC-12, ACC-13, FLD-05..FLD-07, FLD-10,
 *         PRV-01, PRV-02, RD-02 allowlist manager, APP-01..APP-03.
 */
import { ask, tell } from './action-modal.mjs';
import {
  accountTrouble,
  ACCOUNT_AVATAR_ICONS,
  ACTOR_COLORS,
  validateMailPort,
} from './utils.mjs';
import { normalizeAccountSlug } from '../setup-helpers.mjs';

const GOOGLE_DEFAULT_CONFIG = Object.freeze({
  providerId: 'google',
  recommendedAuth: 'oauth2',
  imap: Object.freeze({ host: 'imap.gmail.com', port: 993 }),
  smtp: Object.freeze({ host: 'smtp.gmail.com', port: 465 }),
});

// The providers Mail can sign in to with its own button. What each sign-in may do, and with which servers, is in app.json.
const OAUTH_PROVIDER_LABELS = Object.freeze({
  google: 'Google',
  microsoft: 'Microsoft',
  yahoo: 'Yahoo',
  aol: 'AOL',
});

const offersProviderSignIn = (cfg) => Boolean(OAUTH_PROVIDER_LABELS[(cfg?.providerId || '').toLowerCase()]);

export function normalizeAccountLabel(raw, fallback = 'mail-acct') {
  const cleaned = String(raw || '')
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 32);
  return cleaned || fallback;
}

// The sign-ins in app.json that also connect Calendar.
const CALENDAR_SIGN_INS = Object.freeze({ google: 'google-calendar', microsoft: 'microsoft-calendar' });

export function buildHostOAuthStartPayload({ providerId, email, vaultAccountLabel, calendar = false }) {
  const provider = String(providerId || '').trim().toLowerCase();
  return {
    sign_in: (calendar && CALENDAR_SIGN_INS[provider]) || provider,
    account: normalizeAccountLabel(vaultAccountLabel || email?.split('@')[0], 'mail-acct'),
    email,
  };
}

const OAUTH_POLL_MAX_FAILURES = 5;

export function describeOAuthErrorCode(errorCode, providerId) {
  const label = OAUTH_PROVIDER_LABELS[providerId] || providerId || 'this provider';
  switch (errorCode) {
    case 'cancelled':
      return 'Sign-in was cancelled.';
    case 'imap_disabled_by_tenant':
      return `Your ${label} organization does not let mail apps read this mailbox. Ask its administrator to allow IMAP, or use another mailbox.`;
    case 'redirect_rejected':
      return `${label} did not accept the sign-in from this machine. Open "Manual setup" below and choose "App password" instead.`;
    case 'client_not_configured':
      return `Sign-in with ${label} is not set up on this machine. Open "Manual setup" below and choose "App password" instead.`;
    case 'vault_locked':
      return 'Vault is locked. Unlock it, then sign in again.';
    case 'callback_timeout':
      return `The sign-in with ${label} took too long. Try again.`;
    case 'reauth_required':
      return `${label} did not allow Mail to stay signed in. Sign in again and allow it.`;
    default:
      return `The sign-in with ${label} could not be completed. Try again, or open "Manual setup" below and choose "App password".`;
  }
}

export function createSettingsController({
  modalEl,
  tabsEl,
  panelsByTab,
  closeBtnEl,
  callBackend,
  callbacks,
}) {
  let activeTab = 'setup';
  let latestDiscovery = null;
  // An address another part of Mail (or an agent's mail_open_add_account) wants the setup form to start with.
  let pendingSetupEmail = null;
  // The account that was just added, until its mail server has let it in.
  let connecting = null;
  // An account Mail has, to be signed in or set up again: the form starts with what Mail knows of it.
  let pendingSetupAccount = null;
  let editingAccountId = null;
  let activeOAuthCleanup = null;

  function setTab(tab) {
    if (tab !== 'setup') {
      activeOAuthCleanup?.();
    }
    activeTab = tab;
    tabsEl?.querySelectorAll('button[data-settings-tab]').forEach((btn) => {
      btn.classList.toggle('active', btn.dataset.settingsTab === tab);
      btn.setAttribute('aria-selected', String(btn.dataset.settingsTab === tab));
    });
    for (const [key, panel] of Object.entries(panelsByTab)) {
      panel?.classList.toggle('hidden', key !== tab);
    }
  }

  tabsEl?.addEventListener('click', (e) => {
    const btn = e.target.closest('button[data-settings-tab]');
    if (!btn) return;
    setTab(btn.dataset.settingsTab);
    callbacks.onTabChange?.(btn.dataset.settingsTab);
  });

  function close() {
    activeOAuthCleanup?.();
    connecting = null;
    modalEl?.classList.add('hidden');
  }
  closeBtnEl?.addEventListener('click', close);

  // ---- Tab 1: Add Account (Google-first in plain words; server details tucked behind Manual setup) ----
  function renderSetupTab(panel, state = null) {
    if (!panel) return;
    activeOAuthCleanup?.();
    connecting = null;
    panel.replaceChildren();

    const intro = document.createElement('p');
    intro.className = 'setup-intro';
    intro.textContent = 'Connect your email account to read and send mail here.';

    const emailField = document.createElement('label');
    emailField.className = 'field';
    const emailLabel = document.createElement('span');
    emailLabel.textContent = 'Email address';
    const emailInput = document.createElement('input');
    emailInput.type = 'email';
    emailInput.placeholder = 'you@gmail.com';
    emailInput.setAttribute('inputmode', 'email');
    emailInput.setAttribute('autocomplete', 'email');
    emailInput.value = latestDiscovery?.email || '';
    emailField.append(emailLabel, emailInput);

    const actionsWrap = document.createElement('div');
    actionsWrap.className = 'setup-actions';

    const oauthRow = document.createElement('div');
    oauthRow.className = 'setup-oauth-row';
    const oauthBtn = document.createElement('button');
    oauthBtn.type = 'button';
    oauthBtn.className = 'btn-primary setup-google-btn';
    oauthBtn.dataset.setupAction = 'oauth';
    oauthBtn.textContent = 'Sign in with Google';
    const cancelOAuthBtn = document.createElement('button');
    cancelOAuthBtn.type = 'button';
    cancelOAuthBtn.className = 'btn-ghost setup-cancel-oauth-btn hidden';
    cancelOAuthBtn.textContent = 'Cancel sign-in';
    oauthRow.append(oauthBtn, cancelOAuthBtn);

    const discoverBtn = document.createElement('button');
    discoverBtn.type = 'button';
    discoverBtn.className = 'btn-secondary setup-discover-btn';
    discoverBtn.dataset.setupAction = 'discover';
    discoverBtn.textContent = 'Continue with another provider';

    const calendarLabel = document.createElement('label');
    const calendar = document.createElement('input');
    calendar.type = 'checkbox';
    const calendarText = document.createElement('span');
    calendarText.textContent = 'Also connect Calendar';
    calendarLabel.append(calendar, calendarText);
    actionsWrap.append(calendarLabel, oauthRow, discoverBtn);

    const statusMsg = document.createElement('div');
    statusMsg.className = 'setup-status';
    statusMsg.setAttribute('role', 'status');
    statusMsg.setAttribute('aria-live', 'polite');

    const errBox = document.createElement('div');
    errBox.className = 'setup-error';
    errBox.setAttribute('role', 'alert');

    const manualDetails = document.createElement('details');
    manualDetails.className = 'setup-manual-details';
    manualDetails.open = false;
    const manualSummary = document.createElement('summary');
    manualSummary.className = 'setup-manual-summary';
    manualSummary.textContent = 'Manual setup';
    const formWrap = document.createElement('div');
    formWrap.className = 'setup-form-wrap';
    manualDetails.append(manualSummary, formWrap);

    const mkField = (label, type, value, placeholder = '') => {
      const wrap = document.createElement('label');
      wrap.className = 'field';
      const sp = document.createElement('span');
      sp.textContent = label;
      const inp = document.createElement('input');
      inp.type = type;
      inp.value = value ?? '';
      inp.placeholder = placeholder;
      wrap.append(sp, inp);
      return { wrap, inp };
    };

    const authNote = document.createElement('div');
    authNote.className = 'setup-manual-note';

    const displayName = mkField('Your name', 'text', '', 'Your name (optional)');
    const appPassword = mkField('App password', 'password', '', 'App password');
    appPassword.inp.autocomplete = 'off';
    const vaultEntryField = document.createElement('label');
    vaultEntryField.className = 'field';
    vaultEntryField.hidden = true;
    const vaultEntrySpan = document.createElement('span');
    vaultEntrySpan.textContent = 'Or use a saved password in Vault';
    const vaultEntrySel = document.createElement('select');
    vaultEntrySel.innerHTML = '<option value="">Save the app password above</option>';
    vaultEntryField.append(vaultEntrySpan, vaultEntrySel);
    const vaultLabel = mkField('Name in Vault', 'text', '', 'my-mail');

    const dav = mkField('Calendar server (optional)', 'text', '', 'caldav.icloud.com');
    const authField = document.createElement('label');
    authField.className = 'field';
    const authSpan = document.createElement('span');
    authSpan.textContent = 'Sign-in method';
    const authSel = document.createElement('select');
    authSel.innerHTML =
      '<option value="oauth2">Sign in on the provider\'s website</option><option value="app_password">App password</option>';
    authField.append(authSpan, authSel);

    const imapRow = document.createElement('div');
    imapRow.className = 'field-row';
    const imapHost = mkField('Incoming server (IMAP)', 'text', '', 'imap.example.com');
    const imapPort = mkField('IMAP port', 'number', '993');
    imapRow.append(imapHost.wrap, imapPort.wrap);

    const smtpRow = document.createElement('div');
    smtpRow.className = 'field-row';
    const smtpHost = mkField('Outgoing server (SMTP)', 'text', '', 'smtp.example.com');
    const smtpPort = mkField('SMTP port', 'number', '465');
    smtpRow.append(smtpHost.wrap, smtpPort.wrap);

    const saveBtn = document.createElement('button');
    saveBtn.type = 'button';
    saveBtn.className = 'btn-secondary';
    saveBtn.textContent = 'Save account';

    formWrap.append(
      authNote,
      displayName.wrap,
      authField,
      appPassword.wrap,
      vaultEntryField,
      vaultLabel.wrap,
      dav.wrap,
      imapRow,
      smtpRow,
      saveBtn,
    );

    let activeCfg = GOOGLE_DEFAULT_CONFIG;
    let activeProviderId = 'google';
    let activeProviderLabel = 'Google';
    let vaultEntriesLoaded = false;
    let vaultEntriesCount = 0;

    const loadVaultEntries = async () => {
      if (vaultEntriesLoaded) return;
      vaultEntriesLoaded = true;
      try {
        const res = await callBackend('chariox.account.vault_entries', {});
        const entries = Array.isArray(res?.entries) ? res.entries : [];
        vaultEntriesCount = 0;
        vaultEntrySel.innerHTML = '<option value="">Save the app password above</option>';
        for (const entry of entries) {
          if (!entry?.id) continue;
          const opt = document.createElement('option');
          opt.value = String(entry.id);
          const hostText = Array.isArray(entry.hosts) && entry.hosts.length
            ? ` (${entry.hosts.map((h) => String(h).replace(/^https?:\/\//i, '')).join(', ')})`
            : '';
          opt.textContent = `${entry.name || entry.id}${hostText}`;
          vaultEntrySel.append(opt);
          vaultEntriesCount += 1;
        }
        vaultEntryField.hidden = authSel.value !== 'app_password' || vaultEntriesCount === 0;
      } catch {
        vaultEntriesCount = 0;
        vaultEntryField.hidden = true;
      }
    };

    const syncPasswordMode = () => {
      const isAppPassword = authSel.value === 'app_password';
      const usingExisting = Boolean(vaultEntrySel.value);
      appPassword.wrap.hidden = !isAppPassword || usingExisting;
      if (usingExisting) appPassword.inp.value = '';
      vaultEntryField.hidden = !isAppPassword || vaultEntriesCount === 0;
    };
    vaultEntrySel.addEventListener('change', syncPasswordMode);

    const syncAuthButtons = () => {
      const supportsHostOAuth =
        authSel.value === 'oauth2' && Boolean(OAUTH_PROVIDER_LABELS[activeProviderId]);
      dav.wrap.hidden = authSel.value !== 'app_password';
      calendarLabel.hidden = !supportsHostOAuth || !CALENDAR_SIGN_INS[activeProviderId];
      oauthRow.classList.toggle('hidden', !supportsHostOAuth);
      oauthBtn.textContent = `Sign in with ${activeProviderLabel}`;
      saveBtn.className = supportsHostOAuth ? 'btn-ghost' : 'btn-primary';
      authNote.textContent = supportsHostOAuth
        ? `Sign in with ${activeProviderLabel} in Browser. Your credentials stay in Chariox Vault.`
        : 'Enter your app password below, or use an app password stored in Chariox Vault.';
      syncPasswordMode();
      if (authSel.value === 'app_password') {
        void loadVaultEntries();
      }
    };

    const existingAccountFor = (email) => {
      const normalized = String(email || '').trim().toLowerCase();
      if (!normalized) return null;
      return (state?.accounts ?? []).find((a) => String(a.email || '').trim().toLowerCase() === normalized) || null;
    };

    const defaultVaultLabelFor = (email, explicitLabel = '') => {
      if (explicitLabel) return normalizeAccountLabel(explicitLabel, 'mail-acct');
      const existing = existingAccountFor(email);
      if (existing?.vaultAccountLabel) return normalizeAccountLabel(existing.vaultAccountLabel, 'mail-acct');
      const localPart = email.split('@')[0] || '';
      const candidate = normalizeAccountLabel(localPart, 'mail-acct');
      const normalizedEmail = email.trim().toLowerCase();
      const collision = (state?.accounts ?? []).some(
        (a) =>
          (a.id === candidate || a.vaultAccountLabel === candidate) &&
          String(a.email || '').trim().toLowerCase() !== normalizedEmail,
      );
      return collision && normalizedEmail ? normalizeAccountSlug(normalizedEmail) : candidate;
    };

    /** Says so when the label belongs to another mailbox, before a sign-in or password save could take that one's place. */
    const labelIsFree = (email, candidateLabel = null) => {
      const label = normalizeAccountLabel(candidateLabel ?? vaultLabel.inp.value, 'mail-acct');
      const existing = existingAccountFor(email);
      const targetId = existing?.id || label;
      const owner = (state?.accounts ?? []).find(
        (a) =>
          (a.id !== targetId && (a.id === label || a.vaultAccountLabel === label)) ||
          (a.id === targetId && String(a.email).toLowerCase() !== email.toLowerCase()),
      );
      if (!owner) return true;
      errBox.textContent = `"${label}" is already the Vault label of ${owner.email}. Choose another label for ${email}.`;
      manualDetails.open = true;
      vaultLabel.inp.focus?.();
      return false;
    };

    const applyConfig = (cfg = {}, { expandManual = false } = {}) => {
      activeOAuthCleanup?.();
      activeCfg = cfg;
      // Discovery names the route the provider wants as `recommendedAuth` (Gmail: oauth2): start on it when Mail can sign in
      // to that provider, so "Sign in with Google" shows without touching the method. A provider Mail has no sign-in for
      // (Exchange autodiscover, a custom domain's autoconfig) stays on App password: OAuth there would have no button.
      const authKind =
        cfg.authKind ||
        (cfg.recommendedAuth === 'oauth2' && offersProviderSignIn(cfg)
          ? 'oauth2'
          : cfg.oauth && offersProviderSignIn(cfg)
            ? 'oauth2'
            : 'app_password');
      activeProviderId = (cfg.providerId || '').toLowerCase();
      activeProviderLabel = OAUTH_PROVIDER_LABELS[activeProviderId] || 'Google';

      const email = emailInput.value.trim();
      vaultLabel.inp.value = defaultVaultLabelFor(email, cfg.vaultAccountLabel || '');
      showServers();
      authSel.value = authKind;

      syncAuthButtons();
      manualDetails.open = Boolean(expandManual);
    };

    // A provider sign-in works only with that provider's own servers (app.json): another server typed in by hand takes an
    // app password, and choosing the sign-in again brings the provider's servers back.
    const showServers = () => {
      imapHost.inp.value = activeCfg.imap?.host || '';
      imapPort.inp.value = String(activeCfg.imap?.port || 993);
      smtpHost.inp.value = activeCfg.smtp?.host || '';
      smtpPort.inp.value = String(activeCfg.smtp?.port || 465);
    };
    for (const { inp } of [imapHost, imapPort, smtpHost, smtpPort]) {
      inp.addEventListener('input', () => {
        if (authSel.value !== 'oauth2') return;
        authSel.value = 'app_password';
        syncAuthButtons();
      });
    }
    authSel.addEventListener('change', () => {
      if (authSel.value === 'oauth2' && OAUTH_PROVIDER_LABELS[activeProviderId]) showServers();
      syncAuthButtons();
    });

    let activeFlowId = null;
    let pollTimer = null;
    let pollInFlight = false;
    let pollFailures = 0;
    // Each sign-in attempt gets a number; stopping bumps it, so a start that
    // resolves after the form closed or was cancelled knows it is stale.
    let attempt = 0;
    const stopOAuthPoll = () => {
      attempt += 1;
      if (pollTimer) {
        clearInterval(pollTimer);
        pollTimer = null;
      }
      pollInFlight = false;
      pollFailures = 0;
      activeFlowId = null;
      oauthBtn.disabled = false;
      cancelOAuthBtn.classList.add('hidden');
      if (activeOAuthCleanup === stopOAuthPoll) {
        activeOAuthCleanup = null;
      }
    };

    const registerAccount = async (accountLabelOverride, vaultBindingIdOverride = '') => {
      const email = emailInput.value.trim();
      const checkImap = validateMailPort(Number(imapPort.inp.value), 'IMAP');
      if (!checkImap.ok) throw new Error(checkImap.message);
      const checkSmtp = validateMailPort(Number(smtpPort.inp.value), 'SMTP');
      if (!checkSmtp.ok) throw new Error(checkSmtp.message);
      // Key the Mail account on the same kernel-valid vaultAccountLabel used by GrantAppAccount, so
      // "Always for this agent" on one account matches mail_send({ accountId }).
      // Treat an untouched placeholder ('mail-acct') or whitespace-only label as unset so direct
      // Manual setup derives a unique email-based label instead of overwriting 'mail-acct'.
      const existing = existingAccountFor(email);
      const rawLabel = vaultLabel.inp.value.trim();
      const effectiveLabel =
        accountLabelOverride ||
        (rawLabel && rawLabel !== 'mail-acct' ? rawLabel : defaultVaultLabelFor(email));
      const vaultAccountLabel = normalizeAccountLabel(effectiveLabel, 'mail-default');
      const id = existing?.id || vaultAccountLabel;
      const labelConflict = (state?.accounts ?? []).find(
        (a) =>
          (a.id !== id && (a.id === vaultAccountLabel || a.vaultAccountLabel === vaultAccountLabel)) ||
          (a.id === id && String(a.email || '').trim().toLowerCase() !== email.toLowerCase()),
      );
      if (labelConflict) {
        throw Object.assign(
          new Error(`"${vaultAccountLabel}" is already the Vault label of ${labelConflict.email}. Choose another label for ${email}.`),
          { code: 'LABEL_IN_USE' },
        );
      }
      const davHost = authSel.value === 'app_password' ? dav.inp.value.trim() : '';
      if (davHost && !/^[a-z0-9.-]{1,253}$/i.test(davHost)) {
        throw Object.assign(new Error('Enter a CalDAV server name without a path.'), { code: 'INVALID_INPUT' });
      }
      // Renew an existing account in place (preserving legacy acc-* IDs, drafts, identities, and grants).
      const imap = {
        host: imapHost.inp.value.trim(),
        port: checkImap.port,
        tls: checkImap.port === 993,
        starttls: checkImap.port === 143,
        username: email,
      };
      const smtp = {
        host: smtpHost.inp.value.trim(),
        port: checkSmtp.port,
        tls: checkSmtp.port === 465,
        starttls: checkSmtp.port === 587 || checkSmtp.port === 2525,
        username: email,
      };
      let disconnectedCalendarHost = '';
      if (authSel.value === 'app_password' && !vaultBindingIdOverride) {
        const typedPassword = appPassword.inp.value;
        const chosenVaultId = vaultEntrySel.value;
        if (typedPassword || chosenVaultId) {
          const sameOwnerLabel = existing && existing.vaultAccountLabel === vaultAccountLabel;
          const expectedBindingId = sameOwnerLabel
            ? existing.vaultBindingId || undefined
            : undefined;
          try {
            const saved = await callBackend('chariox.account.save_password', {
              account: vaultAccountLabel,
              ...(typedPassword ? { password: typedPassword } : { vaultCredentialId: chosenVaultId }),
              ...(davHost ? { calendarHost: davHost } : {}),
              ...(expectedBindingId !== undefined ? { expectedBindingId } : {}),
              endpoints: [
                { host: imap.host, port: imap.port, starttls: imap.starttls },
                { host: smtp.host, port: smtp.port, starttls: smtp.starttls },
              ],
            });
            vaultBindingIdOverride = String(saved?.bindingId || '');
            if (saved?.calendarDisconnected) {
              disconnectedCalendarHost = String(saved.disconnectedCalendarHost || '');
            }
            appPassword.inp.value = '';
            vaultEntriesLoaded = false;
          } catch (err) {
            if (err?.code === 'vault_locked') {
              await callBackend('host.open_vault', {}).catch(() => undefined);
              throw Object.assign(new Error('Vault is locked. Unlock Vault, then press Save account again.'), {
                code: 'vault_locked',
              });
            }
            throw err;
          }
        }
      }
      const registered = await callBackend('mail_account_register', {
        id,
        email,
        displayName: displayName.inp.value.trim() || existing?.displayName || '',
        color: existing?.color || ACTOR_COLORS[0].hex,
        authKind: authSel.value,
        vaultAccountLabel,
        vaultBindingId: vaultBindingIdOverride || '',
        // Another server typed in by hand is another provider.
        providerId: activeCfg.imap?.host === imap.host ? activeCfg.providerId || 'generic' : 'generic',
        imap,
        smtp,
      });
      if (!disconnectedCalendarHost && registered?.calendarDisconnected) {
        disconnectedCalendarHost = String(registered.disconnectedCalendarHost || '');
      }
      if (davHost) {
        try {
          await callBackend('mail_connect_caldav', { account: id, host: davHost });
        } catch (calErr) {
          // Make sure Mail's UI shows the saved account and tells the person clearly what succeeded vs failed.
          callbacks.onAccountsChanged?.({ added: true, accountId: id });
          const reason = calErr?.message || 'Could not connect Calendar.';
          throw Object.assign(
            new Error(
              `Mail account ${email} was saved, but Calendar (${davHost}) was not connected: ${reason} Fix the Calendar server or allow it in Vault, then press Save account again.`,
            ),
            { code: calErr?.code || 'CALENDAR_CONNECT_FAILED', accountSaved: true, accountId: id },
          );
        }
      }
      return { accountId: id, disconnectedCalendarHost };
    };

    cancelOAuthBtn.addEventListener('click', async () => {
      const flowId = activeFlowId;
      stopOAuthPoll();
      statusMsg.textContent = 'Cancelling sign-in…';
      if (flowId) {
        await callBackend('chariox.oauth.cancel', { flow_id: flowId }).catch(() => undefined);
      }
      statusMsg.textContent = describeOAuthErrorCode('cancelled', activeProviderId);
    });

    oauthBtn.addEventListener('click', async () => {
      errBox.textContent = '';
      const email = emailInput.value.trim();
      if (!email || !email.includes('@')) {
        errBox.textContent = `Enter your ${activeProviderLabel} email address first.`;
        emailInput.focus?.();
        return;
      }
      if (!vaultLabel.inp.value.trim() || vaultLabel.inp.value.trim() === 'mail-acct') {
        vaultLabel.inp.value = defaultVaultLabelFor(email);
      }
      if (!labelIsFree(email)) return;
      const providerId = activeProviderId;
      const providerLabel = activeProviderLabel;
      const payload = buildHostOAuthStartPayload({
        providerId,
        email,
        vaultAccountLabel: vaultLabel.inp.value,
        calendar: calendar.checked,
      });
      stopOAuthPoll();
      const thisAttempt = attempt;
      activeOAuthCleanup = stopOAuthPoll;
      oauthBtn.disabled = true;
      statusMsg.textContent = `Opening ${providerLabel} sign-in in Browser…`;
      try {
        const started = await callBackend('chariox.oauth.start', payload);
        if (thisAttempt !== attempt) {
          // The form closed or the attempt was cancelled while the flow started:
          // end the flow so no sign-in stays open without a form to finish it.
          if (started?.flow_id) {
            await callBackend('chariox.oauth.cancel', { flow_id: started.flow_id }).catch(() => undefined);
          }
          return;
        }
        if (started?.status === 'failed' || !started?.flow_id) {
          stopOAuthPoll();
          statusMsg.textContent = '';
          errBox.textContent = describeOAuthErrorCode(started?.error_code, providerId);
          return;
        }
        activeFlowId = started.flow_id;
        cancelOAuthBtn.classList.remove('hidden');
        statusMsg.textContent = `Finish signing in to ${providerLabel} in Browser. You'll return to Mail when done.`;
        pollTimer = setInterval(async () => {
          if (!activeFlowId || pollInFlight) return;
          pollInFlight = true;
          let flow;
          try {
            flow = await callBackend('chariox.oauth.status', { flow_id: activeFlowId });
          } catch (err) {
            pollInFlight = false;
            if (thisAttempt !== attempt) return;
            // Ride out a few transient hiccups; a flow the kernel no longer knows
            // (restart, eviction) or a run of failures ends the attempt.
            pollFailures += 1;
            if (err?.code === 'NOT_FOUND' || pollFailures >= OAUTH_POLL_MAX_FAILURES) {
              stopOAuthPoll();
              statusMsg.textContent = '';
              errBox.textContent = `Lost track of the ${providerLabel} sign-in. Try signing in again.`;
            }
            return;
          }
          pollFailures = 0;
          try {
            if (thisAttempt !== attempt || !activeFlowId) return;
            if (flow.status === 'exchanging') {
              statusMsg.textContent = `Finishing ${providerLabel} sign-in…`;
            } else if (flow.status === 'failed') {
              stopOAuthPoll();
              // Row 1379: closing the sign-in tab (or Cancel there) ends the flow as `cancelled`:
              // that is the person's own choice, not an error.
              if (flow.error_code === 'cancelled') {
                statusMsg.textContent = describeOAuthErrorCode('cancelled', providerId);
              } else {
                statusMsg.textContent = '';
                errBox.textContent = describeOAuthErrorCode(flow.error_code, providerId);
              }
            } else if (flow.status === 'completed') {
              if (flow.binding_status === 'awaiting_approval') {
                statusMsg.textContent = 'Approve connecting your account to finish.';
              } else if (flow.binding_status === 'bound') {
                stopOAuthPoll();
                try {
                  const { accountId, disconnectedCalendarHost } = await registerAccount(
                    flow.bound_account?.account || payload.account,
                    flow.bound_account?.vault_binding_id || '',
                  );
                  latestDiscovery = null;
                  waitForServer(accountId, email);
                  callbacks.onAccountsChanged?.({
                    added: true,
                    accountId,
                    email,
                    ...(disconnectedCalendarHost ? { disconnectedCalendarHost } : {}),
                  });
                } catch (regErr) {
                  statusMsg.textContent = '';
                  errBox.textContent = regErr?.message || 'Sign-in succeeded, but saving the mail account failed.';
                }
              } else if (flow.binding_status === 'denied') {
                stopOAuthPoll();
                statusMsg.textContent = '';
                errBox.textContent = 'Account connection was cancelled; nothing was saved.';
              } else if (flow.binding_status === 'failed') {
                stopOAuthPoll();
                statusMsg.textContent = '';
                errBox.textContent = 'Sign-in succeeded, but connecting the account failed. Try again.';
              }
            }
          } finally {
            pollInFlight = false;
          }
        }, 800);
      } catch (err) {
        if (thisAttempt !== attempt) return;
        stopOAuthPoll();
        statusMsg.textContent = '';
        errBox.textContent = describeOAuthErrorCode(err?.code, providerId);
      }
    });

    const waitForServer = (accountId, email) => {
      errBox.textContent = '';
      statusMsg.textContent = `Connecting ${email}…`;
      connecting = { accountId, email, statusMsg, errBox };
    };

    saveBtn.addEventListener('click', async () => {
      errBox.textContent = '';
      const email = emailInput.value.trim();
      if (!email || !email.includes('@')) {
        errBox.textContent = 'Enter a valid email address.';
        emailInput.focus?.();
        return;
      }
      if (!labelIsFree(email)) return;
      try {
        const { accountId, disconnectedCalendarHost } = await registerAccount();
        latestDiscovery = null;
        waitForServer(accountId, email);
        callbacks.onAccountsChanged?.({
          added: true,
          accountId,
          email,
          ...(disconnectedCalendarHost ? { disconnectedCalendarHost } : {}),
        });
      } catch (err) {
        errBox.textContent = err?.message || 'Could not save account.';
      }
    });

    const runDiscovery = async () => {
      errBox.textContent = '';
      const email = emailInput.value.trim();
      if (!email || !email.includes('@')) {
        errBox.textContent = 'Enter your email address first.';
        emailInput.focus?.();
        return;
      }
      statusMsg.textContent = 'Checking your email provider…';
      try {
        const res = await callBackend('mail_setup_discover', { email });
        latestDiscovery = { email, ...res };
        if (res?.found || res?.imap) {
          const isProviderOAuth =
            offersProviderSignIn(res) && (res.recommendedAuth === 'oauth2' || Boolean(res.oauth));
          applyConfig(res, { expandManual: !isProviderOAuth });
          statusMsg.textContent = isProviderOAuth
            ? `Ready to sign in with ${activeProviderLabel}.`
            : 'Review your account details in Manual setup below to connect.';
        } else {
          applyConfig({}, { expandManual: true });
          statusMsg.textContent = 'We could not find settings automatically. Enter them in Manual setup below.';
        }
      } catch (err) {
        applyConfig({}, { expandManual: true });
        statusMsg.textContent = err?.message || 'Could not check your provider. Use Manual setup below.';
      }
    };
    discoverBtn.addEventListener('click', runDiscovery);

    // Start Google-first with Manual setup collapsed.
    applyConfig(latestDiscovery?.imap ? latestDiscovery : GOOGLE_DEFAULT_CONFIG, { expandManual: false });

    panel.append(intro, emailField, actionsWrap, statusMsg, errBox, manualDetails);
    if (pendingSetupAccount) {
      const { email, displayName: name, provider, authKind, vaultAccountLabel, imap, smtp } = pendingSetupAccount;
      pendingSetupAccount = null;
      emailInput.value = email;
      displayName.inp.value = name && name !== email ? name : '';
      applyConfig({ providerId: provider, authKind, vaultAccountLabel, imap, smtp }, { expandManual: authKind !== 'oauth2' });
    } else if (pendingSetupEmail) {
      emailInput.value = pendingSetupEmail;
      pendingSetupEmail = null;
      void runDiscovery();
    }
  }

  // ---- Tab 2: Accounts & Appearance (name, color, avatar, identities, signatures, remove) ----
  function renderAccountsTab(panel, state) {
    if (!panel) return;
    panel.replaceChildren();
    const accounts = state.accounts ?? [];
    if (accounts.length === 0) {
      const empty = document.createElement('p');
      empty.className = 'settings-empty';
      empty.textContent = 'No accounts connected yet. Use the Add tab to connect an account.';
      panel.append(empty);
      return;
    }

    if (!editingAccountId || !accounts.some((a) => a.id === editingAccountId)) {
      editingAccountId = accounts[0].id;
    }

    const selWrap = document.createElement('label');
    selWrap.className = 'field';
    selWrap.innerHTML = '<span>Select account</span>';
    const sel = document.createElement('select');
    for (const acc of accounts) {
      const opt = document.createElement('option');
      opt.value = acc.id;
      opt.textContent = `${acc.displayName || acc.email} <${acc.email}>`;
      sel.append(opt);
    }
    sel.value = editingAccountId;
    sel.addEventListener('change', () => {
      editingAccountId = sel.value;
      renderAccountsTab(panel, state);
    });
    selWrap.append(sel);

    const acc = accounts.find((a) => a.id === editingAccountId);
    const localAppearance = state.accountAppearance?.[acc.id] || {};
    const identities = state.identitiesByAccount?.[acc.id] || [
      {
        id: `id-${acc.id}-default`,
        name: acc.displayName && acc.displayName !== acc.email ? acc.displayName : '',
        email: acc.email,
        replyTo: '',
        signatureText: '',
        signaturePosition: 'below_quote',
      },
    ];
    const primaryIdent = identities[0];

    const nameField = document.createElement('label');
    nameField.className = 'field';
    nameField.innerHTML = '<span>Your name (shown to recipients)</span>';
    const nameInput = document.createElement('input');
    nameInput.type = 'text';
    nameInput.placeholder = 'Your name (optional)';
    const initialName = primaryIdent.name || (acc.displayName && acc.displayName !== acc.email ? acc.displayName : '');
    nameInput.value = initialName && initialName !== acc.email ? initialName : '';
    nameField.append(nameInput);

    // Color swatches
    const swatchField = document.createElement('div');
    swatchField.className = 'field';
    const swatchLbl = document.createElement('span');
    swatchLbl.textContent = 'Account color badge';
    const swatchRow = document.createElement('div');
    swatchRow.className = 'swatch-row';
    let chosenColor = acc.color || ACTOR_COLORS[0].hex;
    for (const c of ACTOR_COLORS) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = `swatch-btn${chosenColor === c.hex ? ' active' : ''}`;
      btn.style.background = c.hex;
      btn.title = c.label;
      btn.addEventListener('click', () => {
        chosenColor = c.hex;
        swatchRow.querySelectorAll('.swatch-btn').forEach((b) => b.classList.remove('active'));
        btn.classList.add('active');
      });
      swatchRow.append(btn);
    }
    swatchField.append(swatchLbl, swatchRow);

    // Avatar mode (monogram / icon / image)
    const avatarRow = document.createElement('div');
    avatarRow.className = 'field-row';
    const avModeField = document.createElement('label');
    avModeField.className = 'field';
    avModeField.innerHTML = '<span>Avatar style</span>';
    const avModeSel = document.createElement('select');
    avModeSel.innerHTML = '<option value="monogram">Monogram</option><option value="icon">Icon</option><option value="image">Image URL</option>';
    avModeSel.value = localAppearance.mode || acc.avatar?.mode || 'monogram';
    avModeField.append(avModeSel);

    const avDetailField = document.createElement('label');
    avDetailField.className = 'field';
    avDetailField.innerHTML = '<span>Icon / Image URL</span>';
    const avIconSel = document.createElement('select');
    for (const ic of ACCOUNT_AVATAR_ICONS) {
      const opt = document.createElement('option');
      opt.value = ic.id;
      opt.textContent = `${ic.glyph} ${ic.label}`;
      avIconSel.append(opt);
    }
    avIconSel.value = localAppearance.iconId || acc.avatar?.iconId || 'mail';
    const avUrlInp = document.createElement('input');
    avUrlInp.type = 'url';
    avUrlInp.placeholder = 'https://...';
    avUrlInp.value = localAppearance.imageUrl || acc.avatar?.imageUrl || '';
    avDetailField.append(avIconSel, avUrlInp);
    const syncAvInputs = () => {
      avIconSel.classList.toggle('hidden', avModeSel.value !== 'icon');
      avUrlInp.classList.toggle('hidden', avModeSel.value !== 'image');
    };
    avModeSel.addEventListener('change', syncAvInputs);
    syncAvInputs();
    avatarRow.append(avModeField, avDetailField);

    // Identity & Signature
    const replyToField = document.createElement('label');
    replyToField.className = 'field';
    replyToField.innerHTML = '<span>Default Reply-To address</span>';
    const replyToInp = document.createElement('input');
    replyToInp.type = 'email';
    replyToInp.placeholder = 'Optional reply-to@example.com';
    replyToInp.value = primaryIdent.replyTo || '';
    replyToField.append(replyToInp);

    const sigField = document.createElement('label');
    sigField.className = 'field';
    sigField.innerHTML = '<span>Signature text (automatically prefixed with "-- ")</span>';
    const sigTextarea = document.createElement('textarea');
    sigTextarea.rows = 3;
    sigTextarea.value = primaryIdent.signatureText || '';
    sigField.append(sigTextarea);

    const sigPosField = document.createElement('label');
    sigPosField.className = 'field';
    sigPosField.innerHTML = '<span>Signature placement on reply</span>';
    const sigPosSel = document.createElement('select');
    sigPosSel.innerHTML = '<option value="below_quote">Below quoted text</option><option value="above_quote">Above quoted text</option>';
    sigPosSel.value = primaryIdent.signaturePosition || 'below_quote';
    sigPosField.append(sigPosSel);

    const actionRow = document.createElement('div');
    actionRow.className = 'reader-toolbar-group';
    const saveBtn = document.createElement('button');
    saveBtn.type = 'button';
    saveBtn.className = 'btn-primary';
    saveBtn.textContent = 'Save appearance & identity';
    saveBtn.addEventListener('click', () => {
      const cleanName = nameInput.value.trim();
      callbacks.onUpdateAccountAppearance(acc.id, {
        displayName: cleanName,
        color: chosenColor,
        avatar: {
          mode: avModeSel.value,
          iconId: avIconSel.value,
          imageUrl: avUrlInp.value.trim(),
        },
        identity: {
          ...primaryIdent,
          name: cleanName,
          replyTo: replyToInp.value.trim(),
          signatureText: sigTextarea.value,
          signaturePosition: sigPosSel.value,
        },
      });
    });

    const removeBtn = document.createElement('button');
    removeBtn.type = 'button';
    removeBtn.className = 'btn-danger-ghost';
    removeBtn.textContent = 'Remove account';
    removeBtn.addEventListener('click', async () => {
      const yes = await ask({
        title: `Remove ${acc.email}?`,
        text: 'Mail deletes what it has stored for this account on this machine. The messages on the mail server stay.',
        confirmLabel: 'Remove account',
        danger: true,
      });
      if (!yes) return;
      try {
        await callBackend('mail_account_remove', { accountId: acc.id });
      } catch (error) {
        await tell({ title: `${acc.email} was not removed`, text: error?.message || 'Mail could not remove the account.' });
        return;
      }
      callbacks.onAccountsChanged?.();
    });

    const serversNote = document.createElement('div');
    serversNote.className = 'setup-manual-note';
    const named = [acc.imap, acc.smtp].filter((server) => server?.host).map(({ host, port }) => `${host} (port ${port})`);
    serversNote.textContent = `Mail servers: ${named.join(' and ')}`;
    const needsSignIn =
      acc.lastErrorCode === 'reauth_required' ||
      acc.lastErrorCode === 'sign_in_refused' ||
      acc.lastErrorCode === 'app_password_required';
    const signInRow = document.createElement('div');
    signInRow.className = 'reader-toolbar-group';
    const againBtn = document.createElement('button');
    againBtn.type = 'button';
    againBtn.className = needsSignIn ? 'btn-primary' : 'btn-ghost';
    againBtn.textContent = acc.authKind === 'oauth2' ? 'Sign in again' : 'Set up again';
    againBtn.addEventListener('click', () => open(state, 'setup', { account: acc }));
    signInRow.append(againBtn);

    actionRow.append(saveBtn, removeBtn);
    panel.append(selWrap, serversNote, signInRow, nameField, swatchField, avatarRow, replyToField, sigField, sigPosField, actionRow);
  }

  // ---- Tab 3: Sync, Delete & Display Policies ----
  function renderDisplayAndSyncTab(panel, state) {
    if (!panel) return;
    panel.replaceChildren();
    const prefs = state.preferences;
    const uiPrefs = state.uiPrefs;

    const mkSelectRow = (label, options, value, onChange) => {
      const wrap = document.createElement('label');
      wrap.className = 'field';
      const sp = document.createElement('span');
      sp.textContent = label;
      const sel = document.createElement('select');
      for (const [val, txt] of options) {
        const opt = document.createElement('option');
        opt.value = val;
        opt.textContent = txt;
        sel.append(opt);
      }
      sel.value = value;
      sel.addEventListener('change', () => onChange(sel.value));
      wrap.append(sp, sel);
      return wrap;
    };

    const row1 = document.createElement('div');
    row1.className = 'field-row';
    row1.append(
      mkSelectRow('Theme', [['system', 'System'], ['light', 'Light'], ['dark', 'Dark']], prefs.theme || 'system', (v) =>
        callbacks.onUpdatePreferences({ theme: v }),
      ),
      mkSelectRow(
        'Message list density',
        [['compact', 'Compact'], ['comfortable', 'Comfortable'], ['relaxed', 'Relaxed']],
        prefs.messageListDensity || 'comfortable',
        (v) => callbacks.onUpdatePreferences({ messageListDensity: v }),
      ),
    );

    const row2 = document.createElement('div');
    row2.className = 'field-row';
    row2.append(
      mkSelectRow(
        'Font size scale',
        [['compact', 'Compact'], ['default', 'Default'], ['large', 'Large'], ['xlarge', 'Extra Large']],
        uiPrefs.fontScale || 'default',
        (v) => callbacks.onUpdateUiPrefs({ fontScale: v }),
      ),
      mkSelectRow(
        'Date/time format',
        [['contextual', 'Contextual'], ['full', 'Full'], ['iso', 'ISO 8601']],
        uiPrefs.dateFormat || 'contextual',
        (v) => callbacks.onUpdateUiPrefs({ dateFormat: v }),
      ),
    );

    const row3 = document.createElement('div');
    row3.className = 'field-row';
    row3.append(
      mkSelectRow(
        'Preview snippet lines',
        [['0', 'None (0)'], ['1', '1 line'], ['2', '2 lines'], ['3', '3 lines']],
        String(uiPrefs.previewLines ?? 2),
        (v) => callbacks.onUpdateUiPrefs({ previewLines: Number(v) }),
      ),
      mkSelectRow(
        'Split-view mode',
        [['auto', 'Auto (Responsive)'], ['always', 'Always'], ['never', 'Single-pane']],
        uiPrefs.splitViewMode || 'auto',
        (v) => callbacks.onUpdateUiPrefs({ splitViewMode: v }),
      ),
    );

    const row4 = document.createElement('div');
    row4.className = 'field-row';
    row4.append(
      mkSelectRow(
        'Delete policy',
        [['trash', 'Move to Trash (recoverable)'], ['mark_deleted', 'Mark as Deleted']],
        uiPrefs.deletePolicy || 'trash',
        (v) => callbacks.onUpdateUiPrefs({ deletePolicy: v }),
      ),
      mkSelectRow(
        'Post-remove navigation',
        [['next', 'Next message'], ['prev', 'Previous message'], ['list', 'Return to list']],
        uiPrefs.postRemoveNav || 'next',
        (v) => callbacks.onUpdateUiPrefs({ postRemoveNav: v }),
      ),
    );

    const row5 = document.createElement('div');
    row5.className = 'field-row';
    row5.append(
      mkSelectRow(
        'Swipe left action',
        [['archive', 'Archive'], ['delete', 'Delete'], ['toggle_read', 'Toggle Read'], ['toggle_star', 'Toggle Star'], ['none', 'None']],
        prefs.swipeLeft || 'archive',
        (v) => callbacks.onUpdatePreferences({ swipeLeft: v }),
      ),
      mkSelectRow(
        'Swipe right action',
        [['toggle_read', 'Toggle Read'], ['archive', 'Archive'], ['toggle_star', 'Toggle Star'], ['delete', 'Delete'], ['none', 'None']],
        prefs.swipeRight || 'toggle_read',
        (v) => callbacks.onUpdatePreferences({ swipeRight: v }),
      ),
    );

    const mkToggle = (title, desc, checked, onChange) => {
      const row = document.createElement('label');
      row.className = 'toggle-row';
      const left = document.createElement('span');
      left.innerHTML = `<strong>${title}</strong><small>${desc}</small>`;
      const cb = document.createElement('input');
      cb.type = 'checkbox';
      cb.checked = Boolean(checked);
      cb.addEventListener('change', () => onChange(cb.checked));
      row.append(left, cb);
      return row;
    };

    const toggles = document.createElement('div');
    toggles.append(
      mkToggle('Confirm before deleting', 'Show confirmation before moving messages to Trash.', prefs.confirmDelete, (v) =>
        callbacks.onUpdatePreferences({ confirmDelete: v }),
      ),
      mkToggle('Mark read on delete', 'Automatically mark deleted messages as read.', uiPrefs.markReadOnDelete, (v) =>
        callbacks.onUpdateUiPrefs({ markReadOnDelete: v }),
      ),
      mkToggle('Subscribed folders only', 'Hide folders you did not subscribe to with your provider.', uiPrefs.subscribedOnly, (v) =>
        callbacks.onUpdateUiPrefs({ subscribedOnly: v }),
      ),
      mkToggle('Reduce animations', 'Show changes at once, without movement.', uiPrefs.reducedMotion, (v) =>
        callbacks.onUpdateUiPrefs({ reducedMotion: v }),
      ),
    );

    panel.append(row1, row2, row3, row4, row5, toggles);
  }

  // ---- Tab 4: Privacy & Data (hideUserAgent, hideTimezone, blockRemoteImages, allowlist, JSON import) ----
  function renderPrivacyTab(panel, state) {
    if (!panel) return;
    panel.replaceChildren();
    const prefs = state.preferences;

    const mkToggle = (title, desc, checked, onChange) => {
      const row = document.createElement('label');
      row.className = 'toggle-row';
      const left = document.createElement('span');
      left.innerHTML = `<strong>${title}</strong><small>${desc}</small>`;
      const cb = document.createElement('input');
      cb.type = 'checkbox';
      cb.checked = Boolean(checked);
      cb.addEventListener('change', () => onChange(cb.checked));
      row.append(left, cb);
      return row;
    };

    const toggles = document.createElement('div');
    toggles.append(
      mkToggle(
        'Do not name the mail app',
        'Your messages do not say that they were written in Chariox.',
        prefs.hideUserAgent,
        (v) => callbacks.onUpdatePreferences({ hideUserAgent: v }),
      ),
      mkToggle(
        'Do not tell your time zone',
        'Your messages carry the time in UTC.',
        prefs.hideTimezone,
        (v) => callbacks.onUpdatePreferences({ hideTimezone: v }),
      ),
      mkToggle(
        'Do not load pictures from the web',
        'Senders cannot see when you read an email. You can allow it for single senders.',
        prefs.blockRemoteImages !== false,
        (v) => callbacks.onUpdatePreferences({ blockRemoteImages: v }),
      ),
    );

    // Remote-image allowlist manager (RD-02)
    const allowTitle = document.createElement('div');
    allowTitle.className = 'rail-section-title settings-section-title';
    allowTitle.textContent = 'Senders whose pictures are always loaded';

    const allowListWrap = document.createElement('div');
    allowListWrap.className = 'settings-list-stack';

    const allowed = state.remoteImagePolicy.listAllowedSenders();
    if (allowed.length === 0) {
      const empty = document.createElement('div');
      empty.className = 'settings-hint';
      empty.textContent = 'None yet.';
      allowListWrap.append(empty);
    } else {
      for (const sender of allowed) {
        const row = document.createElement('div');
        row.className = 'toggle-row';
        const sp = document.createElement('span');
        sp.textContent = sender;
        const rm = document.createElement('button');
        rm.type = 'button';
        rm.className = 'btn-danger-ghost';
        rm.textContent = 'Revoke';
        rm.addEventListener('click', () => {
          callbacks.onRevokeAllowedSender(sender);
          renderPrivacyTab(panel, state);
        });
        row.append(sp, rm);
        allowListWrap.append(row);
      }
    }

    // Settings from a file (ACC-12). No Export here: an App's page cannot hand the person a file.
    const dataTitle = document.createElement('div');
    dataTitle.className = 'rail-section-title settings-section-title';
    dataTitle.textContent = 'Settings from a file';

    const dataRow = document.createElement('div');
    dataRow.className = 'reader-toolbar-group';

    const importLabel = document.createElement('label');
    importLabel.className = 'btn-secondary';
    importLabel.style.cursor = 'pointer';
    importLabel.textContent = 'Choose a file';
    const importInput = document.createElement('input');
    importInput.type = 'file';
    importInput.accept = 'application/json,.json';
    importInput.className = 'sr-only';
    importInput.addEventListener('change', async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      const parsed = await file.text().then(JSON.parse).catch(() => null);
      e.target.value = '';
      if (parsed && typeof parsed === 'object') callbacks.onImportSettings(parsed);
      else await tell({ title: 'Settings were not imported', text: `${file.name} is not a file with Mail settings.` });
    });
    importLabel.append(importInput);

    const dataNote = document.createElement('small');
    dataNote.className = 'settings-hint';
    dataNote.textContent = 'The file holds no passwords; those stay in the Vault.';

    const agentTitle = document.createElement('div');
    agentTitle.className = 'rail-section-title settings-section-title';
    agentTitle.textContent = 'Agents';

    const agentNote = document.createElement('small');
    agentNote.className = 'settings-hint';
    agentNote.textContent = 'What agents may do in Mail is set in Chariox: Settings > Apps > Mail > Agents.';

    dataRow.append(importLabel);
    panel.append(toggles, agentTitle, agentNote, allowTitle, allowListWrap, dataTitle, dataRow, dataNote);
  }

  function open(state, tab = 'setup', { email = null, account = null } = {}) {
    pendingSetupEmail = email;
    if (account && tab === 'setup') pendingSetupAccount = account;
    if (account) editingAccountId = account.id;
    setTab(tab);
    render(state);
    modalEl?.classList.remove('hidden');
  }

  function render(state) {
    renderSetupTab(panelsByTab.setup, state);
    renderAccountsTab(panelsByTab.accounts, state);
    renderDisplayAndSyncTab(panelsByTab.display, state);
    renderPrivacyTab(panelsByTab.privacy, state);
  }

  return {
    open,
    render,
    close,
    /** Says in the form how the account that was just added got on; answers its address once the server let it in. */
    followNewAccount(accounts, letIn) {
      if (!connecting) return null;
      const { accountId, email, statusMsg, errBox } = connecting;
      const account = accounts.find(({ id }) => id === accountId);
      const failed = account?.status === 'error';
      if (!failed && (letIn.has(accountId) || account?.serverReached || account?.status === 'connected')) {
        close();
        return email;
      }
      statusMsg.textContent = failed ? '' : `Connecting ${email}…`;
      errBox.textContent = (failed && accountTrouble(account)?.text) || '';
      return null;
    },
    isOpen: () => !modalEl?.classList.contains('hidden'),
  };
}
