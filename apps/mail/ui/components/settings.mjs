/**
 * Settings & Account Setup Wizard Component
 * Covers: ACC-03..ACC-08, ACC-12, ACC-13, FLD-05..FLD-07, FLD-10,
 *         PRV-01, PRV-02, RD-02 allowlist manager, APP-01..APP-03.
 */
import {
  ACCOUNT_AVATAR_ICONS,
  ACTOR_COLORS,
  SUPPORTED_MAIL_PORTS,
  validateMailPort,
} from './utils.mjs';
import { formatAccountGrantCommand } from '../setup-helpers.mjs';

const OAUTH_PROVIDER_SCOPES = Object.freeze({
  google: ['https://mail.google.com/'],
  microsoft: [
    'offline_access',
    'https://outlook.office.com/IMAP.AccessAsUser.All',
    'https://outlook.office.com/SMTP.Send',
  ],
  yahoo: ['mail-w'],
  aol: ['mail-w'],
});

// A provider Mail can sign in to with its own button (Google, Microsoft, Yahoo, AOL).
const offersProviderSignIn = (cfg) => Boolean(OAUTH_PROVIDER_SCOPES[(cfg?.providerId || '').toLowerCase()]);

const OAUTH_PROVIDER_LABELS = Object.freeze({
  google: 'Google',
  microsoft: 'Microsoft',
  yahoo: 'Yahoo',
  aol: 'AOL',
});

export function normalizeAccountLabel(raw, fallback = 'mail-acct') {
  const cleaned = String(raw || '')
    .toLowerCase()
    .replace(/[^a-z0-9-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 32);
  return cleaned || fallback;
}

export function buildHostOAuthStartPayload({
  providerId,
  email,
  vaultAccountLabel,
  imap,
  smtp,
  scopes,
}) {
  const normalizedProvider = String(providerId || '').trim().toLowerCase();
  const account = normalizeAccountLabel(vaultAccountLabel || email?.split('@')[0], 'mail-acct');
  const vaultCredentialId = `mail-oauth-${normalizedProvider || 'provider'}-${account}`.slice(0, 128);
  const resolvedScopes =
    Array.isArray(scopes) && scopes.length > 0
      ? scopes
      : OAUTH_PROVIDER_SCOPES[normalizedProvider] || [];
  return {
    provider_id: normalizedProvider,
    vault_credential_id: vaultCredentialId,
    scopes: resolvedScopes,
    tcp_endpoints: [
      { host: imap.host, port: imap.port, ...(imap.starttls ? { starttls: true } : {}) },
      { host: smtp.host, port: smtp.port, ...(smtp.starttls ? { starttls: true } : {}) },
    ],
    login_hint: email,
    bind_on_complete: {
      account,
      credential: 'mail-account',
      allow: 'write',
    },
  };
}

const OAUTH_POLL_MAX_FAILURES = 5;

export function describeOAuthErrorCode(errorCode, providerId) {
  const label = OAUTH_PROVIDER_LABELS[providerId] || providerId || 'this provider';
  switch (errorCode) {
    case 'cancelled':
      return 'Sign-in was cancelled. No account credentials were stored.';
    case 'imap_disabled_by_tenant':
      return `${label} organization policy has IMAP disabled or requires admin consent. Ask your tenant administrator to enable IMAP/SMTP OAuth or switch to another mailbox.`;
    case 'redirect_rejected':
      return `${label} rejected the kernel-local OAuth redirect. Switch Authentication method to App Password / Vault Secret below to connect instead.`;
    case 'client_not_configured':
      return `OAuth client configuration for ${label} is not set in Chariox Vault yet. Add the OAuth client entry in Vault or switch to App Password / Vault Secret.`;
    case 'vault_locked':
      return 'Chariox Vault is locked. Unlock the Vault in Chariox and try signing in again.';
    case 'callback_timeout':
      return `Sign-in with ${label} timed out before completion. Try again when ready.`;
    case 'reauth_required':
      return `${label} did not grant offline access. Try signing in again and approve offline mail access.`;
    default:
      return `Sign-in with ${label} could not be completed (${errorCode || 'unknown_error'}). Try again or switch to App Password / Vault Secret.`;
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

  closeBtnEl?.addEventListener('click', () => {
    activeOAuthCleanup?.();
    modalEl?.classList.add('hidden');
  });

  // ---- Tab 1: Setup Wizard (Autoconfig -> OAuth / App Password / Manual with port validation) ----
  function renderSetupTab(panel) {
    if (!panel) return;
    activeOAuthCleanup?.();
    panel.replaceChildren();

    const intro = document.createElement('p');
    intro.style.margin = '0';
    intro.style.fontSize = 'var(--text-xs)';
    intro.style.color = 'var(--muted)';
    intro.textContent = 'Enter your email address to discover IMAP/SMTP servers automatically via ISPDB, HTTPS autoconfig, MX, or DNS SRV. Supported ports: ' + SUPPORTED_MAIL_PORTS.join(', ') + '.';

    const emailField = document.createElement('label');
    emailField.className = 'field';
    emailField.innerHTML = '<span>Email address</span>';
    const emailInput = document.createElement('input');
    emailInput.type = 'email';
    emailInput.placeholder = 'you@example.com';
    emailInput.value = latestDiscovery?.email || '';
    emailField.append(emailInput);

    const discoverRow = document.createElement('div');
    discoverRow.className = 'reader-toolbar-group';
    const discoverBtn = document.createElement('button');
    discoverBtn.type = 'button';
    discoverBtn.className = 'btn-primary';
    discoverBtn.textContent = 'Discover server settings';
    const manualBtn = document.createElement('button');
    manualBtn.type = 'button';
    manualBtn.className = 'btn-ghost';
    manualBtn.textContent = 'Manual setup';
    discoverRow.append(discoverBtn, manualBtn);

    const statusMsg = document.createElement('div');
    statusMsg.style.fontSize = 'var(--text-xs)';
    statusMsg.style.color = 'var(--muted)';

    const formWrap = document.createElement('div');
    formWrap.className = 'hidden';
    formWrap.style.display = 'flex';
    formWrap.style.flexDirection = 'column';
    formWrap.style.gap = '10px';

    const showConfigForm = (cfg = {}) => {
      activeOAuthCleanup?.();
      formWrap.classList.remove('hidden');
      formWrap.replaceChildren();

      // Discovery names the route the provider wants as `recommendedAuth` (Gmail: oauth2): start on it when Mail can sign in
      // to that provider, so "Sign in with Google" shows without touching the method. A provider Mail has no sign-in for
      // (Exchange autodiscover, a custom domain's autoconfig) stays on App password: OAuth there would have no button.
      const authKind = cfg.authKind || (cfg.recommendedAuth === 'oauth2' && offersProviderSignIn(cfg) ? 'oauth2' : cfg.oauth ? 'oauth2' : 'app_password');
      const authNote = document.createElement('div');
      authNote.className = 'reader-banner info';
      authNote.textContent =
        authKind === 'oauth2'
          ? `Provider (${cfg.providerId || 'OAuth'}) supports OAuth 2.0 via Chariox kernel browser. Credentials stay exclusively in the Encrypted Vault.`
          : 'App password / password auth — bind credentials via Chariox Encrypted Vault (never stored in Mail SQLite).';
      formWrap.append(authNote);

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

      const displayName = mkField('Display name', 'text', cfg.displayName || emailInput.value.split('@')[0], 'Work Mail');
      const vaultLabel = mkField('Vault account label', 'text', cfg.vaultAccountLabel || emailInput.value.split('@')[0].replace(/[^a-zA-Z0-9_-]/g, '').slice(0, 24) || 'mail-acct', 'my-mail');

      const imapRow = document.createElement('div');
      imapRow.className = 'field-row';
      const imapHost = mkField('IMAP host', 'text', cfg.imap?.host || '', 'imap.example.com');
      const imapPort = mkField('IMAP port (993 or 143)', 'number', String(cfg.imap?.port || 993));
      imapRow.append(imapHost.wrap, imapPort.wrap);

      const smtpRow = document.createElement('div');
      smtpRow.className = 'field-row';
      const smtpHost = mkField('SMTP host', 'text', cfg.smtp?.host || '', 'smtp.example.com');
      const smtpPort = mkField('SMTP port (465, 587, 2525)', 'number', String(cfg.smtp?.port || 465));
      smtpRow.append(smtpHost.wrap, smtpPort.wrap);

      const authField = document.createElement('label');
      authField.className = 'field';
      const authSpan = document.createElement('span');
      authSpan.textContent = 'Authentication method';
      const authSel = document.createElement('select');
      authSel.innerHTML = '<option value="oauth2">OAuth 2.0 (Kernel Browser)</option><option value="app_password">App Password / Vault Secret</option>';
      authSel.value = authKind;
      authField.append(authSpan, authSel);

      const errBox = document.createElement('div');
      errBox.style.fontSize = 'var(--text-xs)';
      errBox.style.color = 'var(--color-danger)';

      const oauthRow = document.createElement('div');
      oauthRow.className = 'reader-toolbar-group';
      const oauthBtn = document.createElement('button');
      oauthBtn.type = 'button';
      oauthBtn.className = 'btn-primary';
      const providerId = (cfg.providerId || '').toLowerCase();
      const providerLabel = OAUTH_PROVIDER_LABELS[providerId] || 'OAuth';
      oauthBtn.textContent = `Sign in with ${providerLabel}`;
      const cancelOAuthBtn = document.createElement('button');
      cancelOAuthBtn.type = 'button';
      cancelOAuthBtn.className = 'btn-ghost hidden';
      cancelOAuthBtn.textContent = 'Cancel sign-in';
      oauthRow.append(oauthBtn, cancelOAuthBtn);

      const saveBtn = document.createElement('button');
      saveBtn.type = 'button';
      saveBtn.className = 'btn-primary';
      saveBtn.textContent = 'Save & register account';

      const syncAuthButtons = () => {
        const supportsHostOAuth =
          authSel.value === 'oauth2' && Boolean(OAUTH_PROVIDER_SCOPES[providerId]);
        oauthRow.classList.toggle('hidden', !supportsHostOAuth);
        saveBtn.className = supportsHostOAuth ? 'btn-ghost' : 'btn-primary';
      };
      authSel.addEventListener('change', syncAuthButtons);
      syncAuthButtons();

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

      const registerAccount = async (accountLabelOverride) => {
        const email = emailInput.value.trim();
        const checkImap = validateMailPort(Number(imapPort.inp.value), 'IMAP');
        if (!checkImap.ok) throw new Error(`${checkImap.code}: ${checkImap.message}`);
        const checkSmtp = validateMailPort(Number(smtpPort.inp.value), 'SMTP');
        if (!checkSmtp.ok) throw new Error(`${checkSmtp.code}: ${checkSmtp.message}`);
        const id = `acc-${email.replace(/[^a-z0-9]/gi, '-').toLowerCase().slice(0, 48)}`;
        await callBackend('mail_account_register', {
          id,
          email,
          displayName: displayName.inp.value.trim() || email,
          color: ACTOR_COLORS[0].hex,
          authKind: authSel.value,
          vaultAccountLabel:
            accountLabelOverride || normalizeAccountLabel(vaultLabel.inp.value, 'mail-default'),
          providerId: cfg.providerId || 'generic',
          imap: {
            host: imapHost.inp.value.trim(),
            port: checkImap.port,
            tls: checkImap.port === 993,
            starttls: checkImap.port === 143,
            username: email,
          },
          smtp: {
            host: smtpHost.inp.value.trim(),
            port: checkSmtp.port,
            tls: checkSmtp.port === 465,
            starttls: checkSmtp.port === 587 || checkSmtp.port === 2525,
            username: email,
          },
        });
      };

      cancelOAuthBtn.addEventListener('click', async () => {
        const flowId = activeFlowId;
        stopOAuthPoll();
        statusMsg.textContent = 'Cancelling OAuth sign-in…';
        if (flowId) {
          await callBackend('chariox.oauth.cancel', { flow_id: flowId }).catch(() => undefined);
        }
        statusMsg.textContent = describeOAuthErrorCode('cancelled', providerId);
      });

      oauthBtn.addEventListener('click', async () => {
        errBox.textContent = '';
        const email = emailInput.value.trim();
        if (!email || !email.includes('@')) {
          errBox.textContent = 'Enter a valid email address.';
          return;
        }
        const checkImap = validateMailPort(Number(imapPort.inp.value), 'IMAP');
        if (!checkImap.ok) {
          errBox.textContent = `${checkImap.code}: ${checkImap.message}`;
          return;
        }
        const checkSmtp = validateMailPort(Number(smtpPort.inp.value), 'SMTP');
        if (!checkSmtp.ok) {
          errBox.textContent = `${checkSmtp.code}: ${checkSmtp.message}`;
          return;
        }
        const payload = buildHostOAuthStartPayload({
          providerId,
          email,
          vaultAccountLabel: vaultLabel.inp.value,
          imap: {
            host: imapHost.inp.value.trim(),
            port: checkImap.port,
            starttls: checkImap.port === 143,
          },
          smtp: {
            host: smtpHost.inp.value.trim(),
            port: checkSmtp.port,
            starttls: checkSmtp.port === 587 || checkSmtp.port === 2525,
          },
          scopes: cfg.oauth?.scopes,
        });
        stopOAuthPoll();
        const thisAttempt = attempt;
        activeOAuthCleanup = stopOAuthPoll;
        oauthBtn.disabled = true;
        statusMsg.textContent = `Opening ${providerLabel} sign-in in Chariox browser card…`;
        try {
          const started = await callBackend('chariox.oauth.start', payload);
          if (thisAttempt !== attempt) {
            // The form closed or the attempt was cancelled while the flow started:
            // end the flow so no sign-in card stays open without a form to finish it.
            if (started?.flow_id) {
              await callBackend('chariox.oauth.cancel', { flow_id: started.flow_id }).catch(() => undefined);
            }
            return;
          }
          if (started?.status === 'failed' || !started?.flow_id) {
            stopOAuthPoll();
            errBox.textContent = describeOAuthErrorCode(started?.error_code, providerId);
            return;
          }
          activeFlowId = started.flow_id;
          cancelOAuthBtn.classList.remove('hidden');
          statusMsg.textContent = `Complete ${providerLabel} sign-in in the live browser card…`;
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
                errBox.textContent = `Lost track of the ${providerLabel} sign-in. Try signing in again.`;
              }
              return;
            }
            pollFailures = 0;
            try {
              if (thisAttempt !== attempt || !activeFlowId) return;
              if (flow.status === 'exchanging') {
                statusMsg.textContent = `Finishing ${providerLabel} token exchange…`;
              } else if (flow.status === 'failed') {
                stopOAuthPoll();
                errBox.textContent = describeOAuthErrorCode(flow.error_code, providerId);
              } else if (flow.status === 'completed') {
                if (flow.binding_status === 'awaiting_approval') {
                  statusMsg.textContent = 'Approve the account binding card to finish connecting.';
                } else if (flow.binding_status === 'bound') {
                  stopOAuthPoll();
                  try {
                    await registerAccount(flow.bound_account?.account || payload.bind_on_complete.account);
                    statusMsg.textContent = `Connected ${email} with ${providerLabel} OAuth.`;
                    callbacks.onAccountsChanged?.();
                  } catch (regErr) {
                    errBox.textContent = regErr?.message || 'OAuth succeeded, but registering the mail account failed.';
                  }
                } else if (flow.binding_status === 'denied') {
                  stopOAuthPoll();
                  errBox.textContent = 'Account binding was denied; no credentials were kept.';
                } else if (flow.binding_status === 'failed') {
                  stopOAuthPoll();
                  errBox.textContent = 'OAuth sign-in succeeded, but binding the account failed. Retry binding.';
                }
              }
            } finally {
              pollInFlight = false;
            }
          }, 800);
        } catch (err) {
          if (thisAttempt !== attempt) return;
          stopOAuthPoll();
          errBox.textContent = describeOAuthErrorCode(err?.code, providerId);
        }
      });

      saveBtn.addEventListener('click', async () => {
        errBox.textContent = '';
        const email = emailInput.value.trim();
        if (!email || !email.includes('@')) {
          errBox.textContent = 'Enter a valid email address.';
          return;
        }
        try {
          await registerAccount();
          statusMsg.textContent = `Account ${email} registered.`;
          callbacks.onAccountsChanged?.();
        } catch (err) {
          errBox.textContent = err?.message || 'Registration failed';
        }
      });

      formWrap.append(displayName.wrap, vaultLabel.wrap, authField, imapRow, smtpRow, errBox, oauthRow, saveBtn);
    };

    const runDiscovery = async () => {
      const email = emailInput.value.trim();
      if (!email) return;
      statusMsg.textContent = 'Discovering IMAP/SMTP settings…';
      try {
        const res = await callBackend('mail_setup_discover', { email });
        latestDiscovery = { email, ...res };
        if (res?.found || res?.imap) {
          // The CLI grant line is for the app-password route; a provider with Sign in shows no command on the form.
          const grantCmd = offersProviderSignIn(res) ? null : formatAccountGrantCommand(email, res);
          statusMsg.textContent = grantCmd
            ? `Found settings via ${res.source || 'autoconfig'} (${res.providerId || 'generic'}). CLI grant: ${grantCmd}`
            : `Found settings via ${res.source || 'autoconfig'} (${res.providerId || 'generic'}).`;
          showConfigForm(res);
        } else {
          statusMsg.textContent = 'Automatic discovery found no record. Enter server settings manually below.';
          showConfigForm({});
        }
      } catch (err) {
        statusMsg.textContent = err?.message || 'Discovery failed — use manual setup.';
        showConfigForm({});
      }
    };
    discoverBtn.addEventListener('click', runDiscovery);

    manualBtn.addEventListener('click', () => showConfigForm(latestDiscovery || {}));

    panel.append(intro, emailField, discoverRow, statusMsg, formWrap);
    if (pendingSetupEmail) {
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
      panel.textContent = 'No accounts configured yet. Use the Add Account tab first.';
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
        name: acc.displayName || acc.email,
        email: acc.email,
        replyTo: '',
        signatureText: '',
        signaturePosition: 'below_quote',
      },
    ];
    const primaryIdent = identities[0];

    const nameField = document.createElement('label');
    nameField.className = 'field';
    nameField.innerHTML = '<span>Account display name</span>';
    const nameInput = document.createElement('input');
    nameInput.type = 'text';
    nameInput.value = acc.displayName || acc.email;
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
      callbacks.onUpdateAccountAppearance(acc.id, {
        displayName: nameInput.value.trim() || acc.email,
        color: chosenColor,
        avatar: {
          mode: avModeSel.value,
          iconId: avIconSel.value,
          imageUrl: avUrlInp.value.trim(),
        },
        identity: {
          ...primaryIdent,
          name: nameInput.value.trim() || acc.email,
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
      if (!window.confirm(`Remove ${acc.email} and purge its local cache?`)) return;
      await callBackend('mail_account_remove', { accountId: acc.id });
      callbacks.onAccountsChanged?.();
    });

    actionRow.append(saveBtn, removeBtn);
    panel.append(selWrap, nameField, swatchField, avatarRow, replyToField, sigField, sigPosField, actionRow);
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
      mkToggle('Subscribed folders only (LSUB)', 'Show only IMAP subscribed folders.', uiPrefs.subscribedOnly, (v) =>
        callbacks.onUpdateUiPrefs({ subscribedOnly: v }),
      ),
      mkToggle('Reduce animations', 'Disable UI transitions and motion effects.', uiPrefs.reducedMotion, (v) =>
        callbacks.onUpdateUiPrefs({ reducedMotion: v }),
      ),
    );

    panel.append(row1, row2, row3, row4, row5, toggles);
  }

  // ---- Tab 4: Privacy & Data (hideUserAgent, hideTimezone, blockRemoteImages, allowlist, JSON export/import) ----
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
        'Hide User-Agent header',
        'Omit User-Agent and X-Mailer headers on outbound SMTP messages.',
        prefs.hideUserAgent,
        (v) => callbacks.onUpdatePreferences({ hideUserAgent: v }),
      ),
      mkToggle(
        'Hide local timezone in Date header',
        'Emit UTC (+0000) Date headers on outbound messages.',
        prefs.hideTimezone,
        (v) => callbacks.onUpdatePreferences({ hideTimezone: v }),
      ),
      mkToggle(
        'Block remote images by default',
        'Enforce strict CSP img-src data: cid: to stop tracking pixels unless allowed per sender.',
        prefs.blockRemoteImages !== false,
        (v) => callbacks.onUpdatePreferences({ blockRemoteImages: v }),
      ),
    );

    // Remote-image allowlist manager (RD-02)
    const allowTitle = document.createElement('div');
    allowTitle.className = 'rail-section-title';
    allowTitle.style.padding = '8px 0 2px';
    allowTitle.textContent = 'Remote-Image Sender Allowlist';

    const allowListWrap = document.createElement('div');
    allowListWrap.style.display = 'flex';
    allowListWrap.style.flexDirection = 'column';
    allowListWrap.style.gap = '4px';

    const allowed = state.remoteImagePolicy.listAllowedSenders();
    if (allowed.length === 0) {
      const empty = document.createElement('div');
      empty.style.fontSize = 'var(--text-xs)';
      empty.style.color = 'var(--muted)';
      empty.textContent = 'No senders allowed. Remote images remain blocked for all senders.';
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

    // Settings JSON Export / Import (ACC-12)
    const dataTitle = document.createElement('div');
    dataTitle.className = 'rail-section-title';
    dataTitle.style.padding = '12px 0 4px';
    dataTitle.textContent = 'Settings Export & Import (Non-Secret JSON)';

    const dataRow = document.createElement('div');
    dataRow.className = 'reader-toolbar-group';

    const exportBtn = document.createElement('button');
    exportBtn.type = 'button';
    exportBtn.className = 'btn-secondary';
    exportBtn.textContent = 'Export settings JSON';
    exportBtn.addEventListener('click', () => callbacks.onExportSettings());

    const importLabel = document.createElement('label');
    importLabel.className = 'btn-secondary';
    importLabel.style.cursor = 'pointer';
    importLabel.textContent = 'Import settings JSON';
    const importInput = document.createElement('input');
    importInput.type = 'file';
    importInput.accept = 'application/json,.json';
    importInput.className = 'sr-only';
    importInput.addEventListener('change', async (e) => {
      const file = e.target.files?.[0];
      if (!file) return;
      try {
        const parsed = JSON.parse(await file.text());
        callbacks.onImportSettings(parsed);
      } catch {
        window.alert('Invalid settings JSON file.');
      }
      e.target.value = '';
    });
    importLabel.append(importInput);

    const dataNote = document.createElement('small');
    dataNote.style.color = 'var(--muted)';
    dataNote.textContent = 'Passwords and OAuth tokens are never exported; credentials remain in Chariox Encrypted Vault.';

    // Agent Endpoint Access (per-endpoint opt-out; all enabled by default)
    const agentTitle = document.createElement('div');
    agentTitle.className = 'rail-section-title';
    agentTitle.style.padding = '12px 0 4px';
    agentTitle.textContent = 'Agent Endpoint Access';

    const agentDesc = document.createElement('small');
    agentDesc.style.color = 'var(--muted)';
    agentDesc.style.display = 'block';
    agentDesc.style.marginBottom = '6px';
    agentDesc.textContent = 'All Mail actions are available to Chariox agents by default (send, permanent delete, account changes, and preferences still require confirmation). Uncheck any endpoint you do not want agents to access.';

    const agentListWrap = document.createElement('div');
    agentListWrap.id = 'agent-permissions-list';
    agentListWrap.style.display = 'flex';
    agentListWrap.style.flexDirection = 'column';
    agentListWrap.style.gap = '4px';

    const disabledSet = new Set(Array.isArray(prefs.disabledAgentActions) ? prefs.disabledAgentActions : []);
    const availableActions = Array.isArray(state.availableAgentActions) && state.availableAgentActions.length > 0
      ? state.availableAgentActions
      : [];

    if (availableActions.length === 0) {
      const emptyAgents = document.createElement('div');
      emptyAgents.style.fontSize = 'var(--text-xs)';
      emptyAgents.style.color = 'var(--muted)';
      emptyAgents.textContent = 'Connect to the Mail engine to configure per-endpoint agent access.';
      agentListWrap.append(emptyAgents);
    } else {
      const quickRow = document.createElement('div');
      quickRow.className = 'reader-toolbar-group';
      quickRow.style.marginBottom = '4px';
      const enableAllBtn = document.createElement('button');
      enableAllBtn.type = 'button';
      enableAllBtn.className = 'btn-secondary';
      enableAllBtn.textContent = 'Enable all';
      enableAllBtn.addEventListener('click', () => {
        callbacks.onUpdatePreferences({ disabledAgentActions: [] });
      });
      const readOnlyBtn = document.createElement('button');
      readOnlyBtn.type = 'button';
      readOnlyBtn.className = 'btn-secondary';
      readOnlyBtn.textContent = 'Read-only for agents';
      readOnlyBtn.addEventListener('click', () => {
        const nonRead = availableActions.filter((a) => a.effect !== 'read').map((a) => a.name).sort();
        callbacks.onUpdatePreferences({ disabledAgentActions: nonRead });
      });
      quickRow.append(enableAllBtn, readOnlyBtn);
      agentListWrap.append(quickRow);

      for (const action of availableActions) {
        const enabled = !disabledSet.has(action.name);
        const row = mkToggle(
          `${action.name} (${action.effect})`,
          action.description || '',
          enabled,
          (checked) => {
            const next = new Set(disabledSet);
            if (checked) next.delete(action.name);
            else next.add(action.name);
            callbacks.onUpdatePreferences({ disabledAgentActions: [...next].sort() });
          },
        );
        row.dataset.agentAction = action.name;
        agentListWrap.append(row);
      }
    }

    dataRow.append(exportBtn, importLabel);
    panel.append(toggles, agentTitle, agentDesc, agentListWrap, allowTitle, allowListWrap, dataTitle, dataRow, dataNote);
  }

  function open(state, tab = 'setup', { email = null } = {}) {
    pendingSetupEmail = email;
    setTab(tab);
    render(state);
    modalEl?.classList.remove('hidden');
  }

  function render(state) {
    renderSetupTab(panelsByTab.setup);
    renderAccountsTab(panelsByTab.accounts, state);
    renderDisplayAndSyncTab(panelsByTab.display, state);
    renderPrivacyTab(panelsByTab.privacy, state);
  }

  return {
    open,
    render,
    close: () => {
      activeOAuthCleanup?.();
      modalEl?.classList.add('hidden');
    },
    isOpen: () => !modalEl?.classList.contains('hidden'),
  };
}
