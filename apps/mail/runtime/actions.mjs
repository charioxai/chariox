// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import { discoverMailConfig } from './autoconfig.mjs';
import { ISPDB_PROVIDERS, lookupIspdbByDomain } from './ispdb-snapshot.mjs';
import { syncWhole } from './sync-engine.mjs';
import {
  classifyMailAuthError,
  isSignInEndedCode,
  mailSetupPlan,
  signInEndedNext,
  signInNoticeId,
} from './oauth-setup.mjs';
import { canonicalPinnedMessage, computeMessageDigest, sha256Hex } from './canonical.mjs';
import { sanitizeHtml } from './html-sanitize.mjs';
import { generateRfc822MessageId, initRecipientOutcomes } from './outbox.mjs';
import { normalizeAgentDraftHtmlSignOff, normalizeAgentDraftSignOff } from './draft-signoff.mjs';
import { parseSanitizedFromAddress, sanitizeSenderDisplayName } from './sender-name.mjs';

const SETTING_NAMES = {
  hideUserAgent: 'Name of the mail app in messages',
  hideTimezone: 'Your time zone in messages',
  blockRemoteImages: 'Pictures from the web',
  allowRemoteImageSender: 'Always load the pictures of a sender',
  removeRemoteImageSender: 'No longer load the pictures of a sender',
  defaultView: 'First folder',
  messageListDensity: 'Space between emails',
  swipeLeft: 'Swipe left',
  swipeRight: 'Swipe right',
  confirmDelete: 'Question before deleting',
  undoSendDelaySeconds: 'Time to take back a message',
  theme: 'Colors',
  identitiesByAccount: 'Names and signatures',
};

/**
 * Signed UI actions registration list (must match `schemas/ui-actions.json` verbatim).
 */
export function loadUiActionsFromDisk(manifestDir) {
  try {
    const raw = fs.readFileSync(`${manifestDir}/schemas/ui-actions.json`, 'utf8');
    return JSON.parse(raw).uiActions ?? [];
  } catch {
    return [];
  }
}

const ALLOWED_MAIL_PORTS = new Set([143, 465, 587, 993, 2525]);

function assertSupportedPort(port, role) {
  const num = Number(port);
  if (!ALLOWED_MAIL_PORTS.has(num)) {
    const err = new Error(
      `Unsupported ${role} port ${port}; allowed mail ports are 143, 465, 587, 993, 2525`,
    );
    err.code = 'UNSUPPORTED_PORT';
    throw err;
  }
}

// The providers whose own page Mail signs in on (`capabilities.signIn` in app.json).
const SIGN_IN_PROVIDERS = Object.freeze({ google: 'Google', microsoft: 'Microsoft', yahoo: 'Yahoo', aol: 'AOL' });
const MAX_SIGN_INS_KEPT = 8;
// What a connection says when the server's name or port leads nowhere.
const UNREACHABLE = new Set([
  'CONNECT_FAILED', 'CONNECT_TIMEOUT', 'DNS_ERROR', 'DNS_TIMEOUT', 'TLS_HANDSHAKE_TIMEOUT',
  'EAI_AGAIN', 'ECONNREFUSED', 'EHOSTUNREACH', 'ENETUNREACH', 'ENOTFOUND', 'ETIMEDOUT',
]);

/** An account's servers and what keeps mail from coming: the bar, Settings and the agent all name the same server. */
function mailServers(account) {
  const code = account.lastErrorCode;
  const trouble = !code ? null : UNREACHABLE.has(code) ? 'server_unreachable' : code === 'sign_in_refused' ? 'server_refused' : 'mail_not_fetched';
  const named = (server) => ({ host: server?.host ?? '', port: server?.port ?? 0 });
  return { server: account.imap?.host ?? '', trouble, imap: named(account.imap), smtp: named(account.smtp) };
}
const SIGN_IN_LOOKS_LOST = 5;

const isAddress = (text) => text.length <= 254 && /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(text);

function actionError(code, message) {
  return Object.assign(new Error(message), { code });
}

export class MailActions {
  constructor({ db, tcp, sync, outbox, dns, fetchFn, notifications = null, log, uiActions, contacts = null }) {
    this.db = db;
    this.tcp = tcp;
    this.sync = sync;
    this.outbox = outbox;
    this.dns = dns;
    this.fetchFn = fetchFn;
    this.notifications = notifications;
    this.log = log;
    this.uiActions = uiActions ?? [];
    this.contacts = contacts;
    this.ownerContactName = '';
    this.contactSenderNamesByEmail = new Map();
    this.changeSeq = 0;
    this.changeLog = [];
    // Active agent-prepared draft to show visibly in Mail's Compose modal until sent or discarded.
    this.activeComposeDraft = null;
    this.stopped = false;
    // The address and the account name of every sign-in that has not ended yet.
    this.signInsUnderWay = new Set();
  }

  #clearMailNotifications(messageIds) {
    if (!Array.isArray(messageIds) || messageIds.length === 0) return;
    if (typeof this.notifications?.clear !== 'function') return;
    Promise.resolve(this.notifications.clear(messageIds)).catch(() => {});
  }

  recordChange(kind, detail = {}) {
    this.changeSeq += 1;
    this.changeLog.push({ seq: this.changeSeq, delta: { kind, detail, ts: Date.now() } });
    if (this.changeLog.length > 128) {
      this.changeLog.splice(0, this.changeLog.length - 128);
    }
  }

  /** Each address of the people a search in the person's contacts finds. Mail works without contacts. */
  async mailPeople({ query } = {}) {
    let people = [];
    try {
      people = (await this.contacts?.search(String(query ?? ''), 20)) ?? [];
    } catch (err) {
      // The code only: a message could name whom the person looked for.
      this.log?.write('debug', 'contacts search failed', JSON.stringify({ code: err?.code ?? 'UNKNOWN' }));
    }
    return {
      people: people.flatMap((person) =>
        person.emails.map((email) => ({ name: person.name, address: email.address }))),
    };
  }

  // ---- Reserved AV3 backend-served view tools ----

  viewActions() {
    return this.uiActions;
  }

  viewState() {
    const accounts = this.db.listAccounts();
    const folders = this.db.listFolders();
    const outbox = this.db.listOutbox(['queued', 'sending', 'partial_failure', 'paused_rebind', 'uncertain', 'failed']);
    const recent = this.db.searchMessages({ limit: 30 });
    return {
      revision: this.changeSeq,
      accounts: accounts.map((a) => ({
        id: a.id,
        email: a.email,
        displayName: a.displayName,
        provider: a.providerId,
        authKind: a.authKind,
        vaultAccountLabel: a.vaultAccountLabel,
        status: a.status,
        lastErrorCode: a.lastErrorCode,
        ...mailServers(a),
        unreadCount: a.unreadCount,
      })),
      folders,
      recentMessages: recent.map(summarizeMessage),
      outboxPending: outbox.map((o) => ({
        id: o.id,
        accountId: o.accountId,
        from: o.snapshot.from,
        subject: o.snapshot.subject,
        to: o.snapshot.to,
        status: o.status,
        attempts: o.attempts,
        sendAfterMs: o.sendAfterMs || 0,
        recipientOutcomes: o.recipientOutcomes,
        acceptedRecipients: o.acceptedRecipients,
        rejectedRecipients: o.rejectedRecipients,
        lastErrorCode: o.lastErrorCode,
      })),
      identitiesByAccount: this.db.listAllIdentitiesByAccount(),
      remoteImageAllowlist: this.db.listRemoteImageAllowlist(),
      activeComposeDraft: this.activeComposeDraft ? { ...this.activeComposeDraft } : null,
    };
  }

  viewChanges({ since = 0 } = {}) {
    const earliest = this.changeLog.length > 0 ? this.changeLog[0].seq : this.changeSeq + 1;
    const dropped = since > this.changeSeq || (since > 0 && since < earliest - 1);
    const changes = this.changeLog.filter((c) => c.seq > since).slice(0, 128);
    return { latest: this.changeSeq, dropped, changes };
  }

  viewAccount() {
    const accounts = this.db.listAccounts();
    return { account: accounts.length === 1 ? accounts[0].vaultAccountLabel || accounts[0].id : '' };
  }

  // ---- Backend confirmation previews (<= 12 plain text rows) ----

  mailSendPreview(input) {
    if (typeof input?.draftId === 'string' && input.draftId.trim()) {
      const existing = this.db.getDraft(input.draftId.trim());
      if (existing) {
        const same =
          this.activeComposeDraft?.draftId === existing.id &&
          this.activeComposeDraft?.draftVersion === existing.version;
        if (!same) {
          this.activeComposeDraft = { draftId: existing.id, draftVersion: existing.version };
          this.recordChange('open_compose', { draftId: existing.id, draftVersion: existing.version });
        }
      }
    }
    const rows = [
      { label: 'To', value: clip((input?.to ?? []).join(', ') || '(none)', 380) },
    ];
    if (input?.cc?.length) {
      rows.push({ label: 'Cc', value: clip(input.cc.join(', '), 380) });
    }
    if (input?.bcc?.length) {
      rows.push({ label: 'Bcc', value: clip(input.bcc.join(', '), 380) });
    }
    rows.push({ label: 'Subject', value: clip(input?.subject || '(no subject)', 380) });
    const bodyPreview = String(input?.textBody || '').replace(/[\r\n\t]+/g, ' ').trim();
    rows.push({ label: 'Text', value: clip(bodyPreview || '(empty)', 380) });
    if (input?.parts?.length) {
      const names = input.parts.map((p) => p.filename || 'attachment').join(', ');
      rows.push({ label: 'Attachments', value: clip(names, 380) });
    }
    const sendAfterMs = Number(input?.sendAfterMs ?? 0);
    if (Number.isFinite(sendAfterMs) && sendAfterMs > 0) {
      rows.push({ label: 'Scheduled for', value: `${new Date(sendAfterMs).toISOString().slice(0, 16).replace('T', ' ')} UTC` });
    }
    const account = input?.accountId ? this.db.getAccount(input.accountId) : null;
    if (account && isSignInEndedCode(account.lastErrorCode)) {
      rows.push({
        label: 'Account',
        value: clip(`Sign-in ended for ${account.email} — sign in again before sending`, 380),
      });
    }
    return { rows: rows.slice(0, 12) };
  }

  mailDeletePermanentPreview(input) {
    const ids = Array.isArray(input?.messageIds) ? input.messageIds : [];
    const subjects = ids
      .slice(0, 5)
      .map((id) => this.db.getMessageById(id)?.subject || id)
      .join('; ');
    return {
      rows: [
        { label: 'Action', value: 'Delete emails for good. This cannot be undone.' },
        { label: 'Count', value: String(ids.length) },
        { label: 'Emails', value: clip(subjects || '(none)', 380) },
      ],
    };
  }

  mailConnectCalDavPreview({ account, host }) {
    return { rows: [{ label: 'Account', value: account }, { label: 'Calendar server', value: host }] };
  }

  async mailConnectCalDav({ account, host }) {
    const current = this.db.getAccount(account);
    if (current && (current.vaultAccountLabel !== account || current.authKind !== 'app_password')) {
      throw new Error('Choose a Mail account with an app password.');
    }
    const expected = current?.vaultBindingId || undefined;
    const grant = await this.tcp.connectCalendar({ account, host, expected });
    // During manual setup Mail registers the new account with this binding next.
    if (current) {
      this.db.updateCalendarBinding(account, current.vaultBindingId, grant.bindingId);
      this.sync.stopIdle(account);
      this.sync.startIdle(account);
      this.recordChange('account_registered', { accountId: account });
    }
    return grant;
  }

  mailAccountRegisterPreview(input) {
    return {
      rows: [
        { label: 'Action', value: this.db.getAccount(input?.id) ? 'Change a mail account' : 'Add a mail account' },
        { label: 'Email', value: clip(String(input?.email || ''), 380) },
        { label: 'Incoming server', value: clip(`${input?.imap?.host || ''}:${input?.imap?.port || ''}`, 380) },
        { label: 'Outgoing server', value: clip(`${input?.smtp?.host || ''}:${input?.smtp?.port || ''}`, 380) },
      ],
    };
  }

  mailAccountRemovePreview(input) {
    return {
      rows: [
        { label: 'Action', value: 'Remove a mail account and its mail from this machine' },
        { label: 'Account', value: clip(this.db.getAccount(input?.accountId)?.email || String(input?.accountId || ''), 380) },
      ],
    };
  }

  mailOutboxReconcilePreview(input) {
    const { resolveOutboxId, resolution } = input ?? {};
    const snapshot = resolveOutboxId ? this.db.getOutboxRow(resolveOutboxId)?.snapshot : null;
    const action = {
      mark_sent: 'Note a message as sent',
      to_draft: 'Do not send a message: move it back to Drafts',
      send_again: 'Send a message from the Outbox',
      retry_rejected: 'Send a message again to those who did not get it',
    }[resolution];
    return {
      rows: [
        { label: 'Action', value: action ?? 'Send the messages that wait in the Outbox' },
        ...(snapshot ? [{ label: 'To', value: clip(snapshot.to.join(', ') || '(none)', 380) }, { label: 'Subject', value: clip(snapshot.subject || '(no subject)', 380) }] : []),
      ],
    };
  }

  mailPreferencesPreview(input) {
    const update = input?.update && typeof input.update === 'object' ? input.update : null;
    const keys = update ? Object.keys(update) : [];
    return {
      rows: [
        { label: 'Action', value: update ? 'Change the settings of Mail' : 'Read the settings of Mail' },
        { label: 'Settings', value: clip(keys.map((key) => SETTING_NAMES[key] ?? key).join(', ') || 'None', 380) },
      ],
    };
  }

  // ---- Core Mail Tools & Actions ----

  /**
   * Resolves the sanitized sender/owner display name for an account from:
   * 1. the active/default identity name,
   * 2. the account's displayName,
   * 3. the person's Contacts My Card / self contact (cached via refreshOwnerSenderNames).
   */
  resolveAccountSenderName(account, identity = null) {
    const email = identity?.email || account?.email || '';
    const fromIdentity = sanitizeSenderDisplayName(identity?.name, email);
    if (fromIdentity) return fromIdentity;
    const fromAccount = sanitizeSenderDisplayName(account?.displayName, email);
    if (fromAccount) return fromAccount;
    const emailKey = String(email).trim().toLowerCase();
    const fromEmailContact = emailKey
      ? sanitizeSenderDisplayName(this.contactSenderNamesByEmail.get(emailKey), email)
      : '';
    if (fromEmailContact) return fromEmailContact;
    return sanitizeSenderDisplayName(this.ownerContactName, email);
  }

  /**
   * Best-effort lookup of the owner's name in Contacts (My Card `isMe` or matching self email)
   * so accounts whose provider label was stripped still know the owner's name for signing.
   */
  async refreshOwnerSenderNames(accountId = null) {
    if (!this.contacts) return;
    const accounts = accountId
      ? [this.db.getAccount(accountId)].filter(Boolean)
      : this.db.listAccounts();
    let foundMyCard = '';
    for (const acc of accounts) {
      const email = String(acc.email ?? '').trim();
      if (!email || typeof this.contacts.lookup !== 'function') continue;
      const emailKey = email.toLowerCase();
      try {
        const matches = (await this.contacts.lookup({ email })) ?? [];
        const meMatch = matches.find((p) => p?.isMe) ?? matches[0];
        const safe = sanitizeSenderDisplayName(meMatch?.name, email);
        if (safe) {
          this.contactSenderNamesByEmail.set(emailKey, safe);
          if (meMatch?.isMe && !foundMyCard) foundMyCard = safe;
        } else {
          this.contactSenderNamesByEmail.delete(emailKey);
        }
      } catch (err) {
        this.log?.write('debug', 'contacts sender lookup failed', JSON.stringify({ code: err?.code ?? 'UNKNOWN' }));
      }
    }
    if (foundMyCard) {
      this.ownerContactName = foundMyCard;
    } else if (typeof this.contacts.search === 'function') {
      try {
        const people = (await this.contacts.search('', 50)) ?? [];
        const myCard = people.find((p) => p?.isMe);
        const safe = sanitizeSenderDisplayName(myCard?.name, '');
        this.ownerContactName = safe;
      } catch (err) {
        this.log?.write('debug', 'contacts owner search failed', JSON.stringify({ code: err?.code ?? 'UNKNOWN' }));
      }
    }
  }

  mailAccounts() {
    const accounts = this.db.listAccounts();
    return {
      accounts: accounts.map((a) => {
        const signInEnded = isSignInEndedCode(a.lastErrorCode);
        const defaultIdentity = this.db.getDefaultIdentity(a.id);
        const senderName = this.resolveAccountSenderName(a, defaultIdentity);
        const signatureText = String(defaultIdentity?.signature_text ?? '').trim();
        return {
          id: a.id,
          email: a.email,
          displayName: a.displayName,
          senderName,
          ...(signatureText ? { signatureText } : {}),
          color: a.color,
          provider: a.providerId,
          authKind: a.authKind,
          vaultAccountLabel: a.vaultAccountLabel,
          status: a.status,
          lastErrorCode: a.lastErrorCode,
          ...mailServers(a),
          unreadCount: a.unreadCount,
          sendPermitted: !signInEnded,
          signInEnded,
          ...(signInEnded ? { next: signInEndedNext(a) } : {}),
        };
      }),
    };
  }

  async mailAccountRegister(input) {
    assertSupportedPort(input.imap?.port, 'IMAP');
    assertSupportedPort(input.smtp?.port, 'SMTP');
    const prev = this.db.getAccount(input.id);
    // The Vault label is the account's name in Mail: a second mailbox under it would take the place of the first.
    if (prev && prev.email.toLowerCase() !== String(input.email).trim().toLowerCase()) {
      throw Object.assign(new Error(`"${prev.vaultAccountLabel}" is already the Vault label of ${prev.email}. Choose another label for ${input.email}.`), { code: 'LABEL_IN_USE' });
    }
    if (prev && prev.vaultBindingId && input.vaultBindingId && prev.vaultBindingId !== input.vaultBindingId) {
      this.sync?.stopIdle?.(input.id);
    }
    const senderName = sanitizeSenderDisplayName(input.displayName, input.email);
    const account = this.db.upsertAccount({
      id: input.id,
      email: input.email,
      displayName: senderName,
      color: input.color || '#2563eb',
      authKind: input.authKind || 'app_password',
      vaultAccountLabel: input.vaultAccountLabel,
      vaultBindingId: input.vaultBindingId || '',
      providerId: input.providerId || 'generic',
      imap: input.imap,
      smtp: input.smtp,
    });
    // Ensure default INBOX folder row exists immediately so UI can render.
    this.db.upsertFolder({ accountId: account.id, path: 'INBOX', specialUse: 'inbox' });
    this.sync?.startIdle?.(account.id);
    this.sync?.startPeriodicPoll?.();
    if (typeof this.sync?.syncAccount === 'function') {
      this.db.setAccountStatus(account.id, 'syncing', null);
      this.recordChange('account_registered', { accountId: account.id });
      queueMicrotask(() => {
        syncWhole(this.sync, account.id).catch((err) => {
          this.log?.write?.(
            'debug',
            'initial account sync failed',
            JSON.stringify({ accountId: account.id, error: err?.message ?? String(err) }),
          );
        });
      });
      return { account: this.db.getAccount(account.id) ?? account };
    }
    this.recordChange('account_registered', { accountId: account.id });
    return { account };
  }

  mailAccountRemove({ accountId }) {
    this.sync?.stopIdle?.(accountId);
    this.db.removeAccount(accountId);
    this.#clearMailNotifications([signInNoticeId(accountId)]);
    this.recordChange('account_removed', { accountId });
    return { removed: true, accountId };
  }

  mailFolders({ accountId = null } = {}) {
    return { folders: this.db.listFolders(accountId) };
  }

  async mailSync({ accountId = null, folder = null } = {}) {
    if (accountId) {
      return folder ? await this.sync.syncAccount(accountId, folder) : await syncWhole(this.sync, accountId);
    }
    return { results: await this.sync.syncAllAccounts() };
  }

  #isDraftsFolderQuery(input = {}) {
    const folder = String(input.folder ?? '').trim();
    if (!folder) return false;
    if (folder.toLowerCase() === 'drafts') return true;
    const folders = this.db.listFolders(input.accountId ?? null);
    return folders.some(
      (f) => f.specialUse === 'drafts' && (f.path === folder || f.path.toLowerCase() === folder.toLowerCase()),
    );
  }

  mailSearch(input = {}) {
    const messages = this.db.searchMessages(input).map(summarizeMessage);
    if (!input.unreadOnly && !input.starredOnly && (input.everywhere || this.#isDraftsFolderQuery(input))) {
      const drafts = this.db.listDrafts(input);
      if (drafts.length > 0) {
        const accountsById = new Map(this.db.listAccounts().map((a) => [a.id, a]));
        const folders = this.db.listFolders(input.accountId ?? null);
        const draftFolderPathByAccount = new Map();
        for (const f of folders) {
          if (f.specialUse === 'drafts' && !draftFolderPathByAccount.has(f.accountId)) {
            draftFolderPathByAccount.set(f.accountId, f.path);
          }
        }
        const draftSummaries = drafts.map((d) => {
          const acc = accountsById.get(d.accountId);
          const env = d.envelope ?? {};
          const folderPath = draftFolderPathByAccount.get(d.accountId) || String(input.folder || 'Drafts');
          return {
            id: d.id,
            draftId: d.id,
            draftVersion: d.version,
            isLocalDraft: true,
            occurrenceId: `local-draft:${d.id}`,
            threadId: `local-draft:${d.id}`,
            accountId: d.accountId,
            folder: folderPath,
            subject: env.subject || '(no subject)',
            from: parseSanitizedFromAddress(env.from, acc?.email || ''),
            to: (env.to ?? []).map((addr) => ({ name: '', address: String(addr) })),
            dateMs: d.updatedAtMs,
            snippet: String(d.textBody || '').replace(/\s+/g, ' ').trim().slice(0, 180),
            unread: false,
            starred: false,
            labels: ['Draft'],
            hasAttachments: Array.isArray(d.parts) && d.parts.length > 0,
          };
        });
        const limit = Math.min(Math.max(1, Number(input.limit ?? 150)), 500);
        const merged = [...draftSummaries, ...messages]
          .sort((a, b) => (b.dateMs || 0) - (a.dateMs || 0))
          .slice(0, limit);
        return { messages: merged };
      }
    }
    return { messages };
  }

  mailRead(input = {}) {
    const prefs = this.db.getPreferences();
    let messages = [];
    if (input.occurrenceId) {
      const m = this.db.getMessageByOccurrenceId(input.occurrenceId);
      if (m) messages = [m];
    } else if (input.messageId) {
      const m = this.db.getMessageById(input.messageId);
      if (m) messages = [m];
    } else if (input.threadId) {
      messages = this.db.getThreadMessages(input.threadId);
    }
    if (messages.length === 0) {
      const err = new Error('Message or thread not found');
      err.code = 'NOT_FOUND';
      throw err;
    }

    const MAX_RESPONSE_BYTES = 192 * 1024;
    const isThreadQuery = !input.occurrenceId && !input.messageId && Boolean(input.threadId);
    const messageCursor = Math.max(0, Number(input.messageCursor ?? 0));
    const messageLimit = Math.min(Math.max(1, Number(input.messageLimit ?? 10)), 50);
    // On multi-message thread queries, per-message section offsets start at 0 for each message;
    // callers resume any curtailed message independently by passing its `messageId` + section offsets.
    const bodyOffset = isThreadQuery ? 0 : Math.max(0, Number(input.bodyOffset ?? 0));
    const requestedBodyLimit = Math.min(Math.max(1, Number(input.bodyLimit ?? 64 * 1024)), 128 * 1024);
    const htmlOffset = isThreadQuery ? 0 : Math.max(0, Number(input.htmlOffset ?? 0));
    const requestedHtmlLimit = Math.min(Math.max(1, Number(input.htmlLimit ?? 32 * 1024)), 96 * 1024);
    const toOffset = isThreadQuery ? 0 : Math.max(0, Number(input.toOffset ?? 0));
    const toLimit = Math.min(Math.max(1, Number(input.toLimit ?? 20)), 100);
    const ccOffset = isThreadQuery ? 0 : Math.max(0, Number(input.ccOffset ?? 0));
    const ccLimit = Math.min(Math.max(1, Number(input.ccLimit ?? 20)), 100);
    const attachmentOffset = isThreadQuery ? 0 : Math.max(0, Number(input.attachmentOffset ?? 0));
    const attachmentLimit = Math.min(Math.max(1, Number(input.attachmentLimit ?? 20)), 100);

    const hydrated = [];
    const wrapperOverhead = 256;
    let usedBytes = wrapperOverhead;
    let nextMessageCursor = null;

    for (let idx = messageCursor; idx < messages.length && hydrated.length < messageLimit; idx += 1) {
      const m = messages[idx];
      const body = this.db.getMessageBody(m.id);
      const allAttachments = this.db.getMessageAttachments(m.id);
      const allTo = Array.isArray(m.to) ? m.to : [];
      const allCc = Array.isArray(m.cc) ? m.cc : [];

      const entry = {
        id: m.id,
        occurrenceId: m.occurrenceId,
        accountId: m.accountId,
        folder: clip(m.folder, 256),
        threadId: m.threadId,
        subject: m.subject ? clip(m.subject, 512) : '',
        from: clipAddress(m.from),
        to: [],
        toTotal: allTo.length,
        cc: [],
        ccTotal: allCc.length,
        dateMs: m.dateMs,
        unread: m.unread,
        starred: m.starred,
        labels: (m.labels ?? []).slice(0, 32).map((l) => clip(l, 64)),
        textBody: '',
        textBodyTotalBytes: 0,
        sanitizedHtmlExcerpt: '',
        blockedRemoteImages: 0,
        listUnsubscribe: m.listUnsubscribe,
        attachments: [],
        attachmentsTotal: allAttachments.length,
      };
      const entryBudget = MAX_RESPONSE_BYTES - usedBytes - 1024;
      if (hydrated.length > 0 && entryBudget < 4096) {
        nextMessageCursor = idx;
        break;
      }

      let curBytes = Buffer.byteLength(JSON.stringify(entry), 'utf8');
      // Dynamically budget `to` and `cc` independently using actual JSON-encoded bytes so
      // curtailing one list never skips or replays entries in the other.
      const maxToBytes = Math.max(2048, Math.floor(entryBudget * 0.16));
      let toAdded = 0;
      let toBytes = 0;
      const maxToCount = Math.min(toLimit, Math.max(0, allTo.length - toOffset));
      for (let i = 0; i < maxToCount; i += 1) {
        const nextTo = clipAddress(allTo[toOffset + i]);
        const delta = Buffer.byteLength(JSON.stringify(nextTo), 'utf8') + 1;
        if (toAdded > 0 && toBytes + delta > maxToBytes) break;
        entry.to.push(nextTo);
        toBytes += delta;
        curBytes += delta;
        toAdded += 1;
      }
      if (toOffset + toAdded < allTo.length) {
        entry.nextToOffset = toOffset + toAdded;
        curBytes += 32;
      }

      const maxCcBytes = Math.max(2048, Math.floor(entryBudget * 0.16));
      let ccAdded = 0;
      let ccBytes = 0;
      const maxCcCount = Math.min(ccLimit, Math.max(0, allCc.length - ccOffset));
      for (let i = 0; i < maxCcCount; i += 1) {
        const nextCc = clipAddress(allCc[ccOffset + i]);
        const delta = Buffer.byteLength(JSON.stringify(nextCc), 'utf8') + 1;
        if (ccAdded > 0 && ccBytes + delta > maxCcBytes) break;
        entry.cc.push(nextCc);
        ccBytes += delta;
        curBytes += delta;
        ccAdded += 1;
      }
      if (ccOffset + ccAdded < allCc.length) {
        entry.nextCcOffset = ccOffset + ccAdded;
        curBytes += 32;
      }

      // Dynamically budget attachments using actual JSON-encoded bytes.
      const maxAttBytes = Math.max(2048, Math.floor(entryBudget * 0.25));
      let attAdded = 0;
      let attBytes = 0;
      const maxAttCount = Math.min(attachmentLimit, Math.max(0, allAttachments.length - attachmentOffset));
      for (let i = 0; i < maxAttCount; i += 1) {
        const a = allAttachments[attachmentOffset + i];
        const fnClip = clipJsonBytes(a.filename, 1024);
        const ctClip = clipJsonBytes(a.contentType, 256);
        const cidClip = a.contentId ? clipJsonBytes(a.contentId, 512) : { value: null, truncated: false };
        const attObj = {
          id: a.id,
          filename: fnClip.value,
          contentType: ctClip.value,
          sizeBytes: a.sizeBytes,
          isInline: a.isInline,
          contentId: cidClip.value,
          ...(fnClip.truncated || ctClip.truncated || cidClip.truncated ? { truncated: true } : {}),
        };
        const delta = Buffer.byteLength(JSON.stringify(attObj), 'utf8') + 1;
        if (attAdded > 0 && attBytes + delta > maxAttBytes) break;
        entry.attachments.push(attObj);
        attBytes += delta;
        curBytes += delta;
        attAdded += 1;
      }
      if (attachmentOffset + attAdded < allAttachments.length) {
        entry.nextAttachmentOffset = attachmentOffset + attAdded;
        curBytes += 40;
      }

      // Dynamically budget textBody, sanitizedHtmlExcerpt, and optional rawHeaders by actual JSON-encoded size.
      const fullText = String(body?.text_body ?? '');
      const textBuf = Buffer.from(fullText, 'utf8');
      entry.textBodyTotalBytes = textBuf.length;
      const startByte = idx === messageCursor ? Math.min(bodyOffset, textBuf.length) : 0;
      const remainingForBody = Math.max(1024, entryBudget - curBytes - 2048);
      const bodyJsonBudget = Math.min(requestedBodyLimit, Math.floor(remainingForBody * 0.7));
      let endByte = Math.min(startByte + bodyJsonBudget, textBuf.length);
      let slicedText = sliceUtf8Clean(textBuf, startByte, endByte);
      while (Buffer.byteLength(JSON.stringify(slicedText), 'utf8') > bodyJsonBudget && endByte > startByte) {
        endByte = startByte + Math.floor((endByte - startByte) * 0.75);
        slicedText = sliceUtf8Clean(textBuf, startByte, endByte);
      }
      const actualEndByte = startByte + Buffer.byteLength(slicedText, 'utf8');
      entry.textBody = slicedText;
      curBytes += Buffer.byteLength(JSON.stringify(slicedText), 'utf8');
      if (actualEndByte < textBuf.length) {
        entry.nextBodyOffset = actualEndByte;
        curBytes += 32;
      }

      const sanitized = sanitizeHtml(body?.html_body || '', {
        blockRemoteImages: prefs.blockRemoteImages,
      });
      entry.blockedRemoteImages = sanitized.blockedRemoteImages;
      const htmlBuf = Buffer.from(sanitized.html || '', 'utf8');
      entry.sanitizedHtmlTotalBytes = htmlBuf.length;
      const startHtmlByte = idx === messageCursor ? Math.min(htmlOffset, htmlBuf.length) : 0;
      const htmlJsonBudget = Math.max(0, Math.min(requestedHtmlLimit, entryBudget - curBytes - 512));
      if (htmlJsonBudget > 64 && startHtmlByte < htmlBuf.length) {
        let endHtmlByte = Math.min(startHtmlByte + htmlJsonBudget, htmlBuf.length);
        let htmlSlice = sliceUtf8Clean(htmlBuf, startHtmlByte, endHtmlByte);
        while (Buffer.byteLength(JSON.stringify(htmlSlice), 'utf8') > htmlJsonBudget && endHtmlByte > startHtmlByte) {
          endHtmlByte = startHtmlByte + Math.floor((endHtmlByte - startHtmlByte) * 0.75);
          htmlSlice = sliceUtf8Clean(htmlBuf, startHtmlByte, endHtmlByte);
        }
        if (endHtmlByte < htmlBuf.length) {
          // End a partial excerpt before a tag it would cut, so an inline image's data: URL
          // arrives whole with the next part instead of rendering broken (row 961).
          const openTag = htmlSlice.lastIndexOf('<');
          if (openTag > 0 && openTag > htmlSlice.lastIndexOf('>')) htmlSlice = htmlSlice.slice(0, openTag);
        }
        const actualHtmlEnd = startHtmlByte + Buffer.byteLength(htmlSlice, 'utf8');
        entry.sanitizedHtmlExcerpt = htmlSlice;
        curBytes += Buffer.byteLength(JSON.stringify(htmlSlice), 'utf8');
        if (actualHtmlEnd < htmlBuf.length) {
          entry.nextHtmlOffset = actualHtmlEnd;
          entry.sanitizedHtmlTruncated = true;
          curBytes += 48;
        }
      } else if (startHtmlByte < htmlBuf.length) {
        entry.nextHtmlOffset = startHtmlByte;
        entry.sanitizedHtmlTruncated = true;
      }

      if (input.includeRawHeaders) {
        const hdrBudget = Math.max(0, Math.min(16 * 1024, entryBudget - curBytes - 256));
        if (hdrBudget > 64) {
          let rawHdr = String(body?.raw_headers ?? '').slice(0, hdrBudget);
          while (Buffer.byteLength(JSON.stringify(rawHdr), 'utf8') > hdrBudget && rawHdr.length > 0) {
            rawHdr = rawHdr.slice(0, Math.floor(rawHdr.length * 0.75));
          }
          entry.rawHeaders = rawHdr;
        }
      }

      const entryBytes = Buffer.byteLength(JSON.stringify(entry), 'utf8');
      if (hydrated.length > 0 && usedBytes + entryBytes > MAX_RESPONSE_BYTES) {
        nextMessageCursor = idx;
        break;
      }
      hydrated.push(entry);
      usedBytes += entryBytes;
      if (idx + 1 < messages.length && hydrated.length === messageLimit) {
        nextMessageCursor = idx + 1;
      }
    }

    return {
      threadId: messages[0].threadId,
      messages: hydrated,
      ...(nextMessageCursor != null ? { nextMessageCursor } : {}),
    };
  }

  mailAttachmentStage(input) {
    const MAX_CHUNK_BYTES = 256 * 1024;
    const MAX_TOTAL_BYTES = 25 * 1024 * 1024;
    const uploadId = input.uploadId || `part-${randomUUID().slice(0, 12)}`;
    if (!/^[a-zA-Z0-9_-]{4,64}$/.test(uploadId)) {
      const err = new Error('Invalid uploadId');
      err.code = 'INVALID_ARGUMENT';
      throw err;
    }
    const chunk = Buffer.from(input.dataBase64 || '', 'base64');
    if (chunk.length > MAX_CHUNK_BYTES) {
      const err = new Error('Attachment chunk exceeds 256 KiB limit');
      err.code = 'CHUNK_TOO_LARGE';
      throw err;
    }
    const blobPath = `${this.db.blobsDir}/${uploadId}.bin`;
    const currentSize = fs.existsSync(blobPath) ? fs.statSync(blobPath).size : 0;
    if (input.offset !== currentSize) {
      const err = new Error(`Expected offset ${currentSize}, got ${input.offset}`);
      err.code = 'INVALID_OFFSET';
      throw err;
    }
    if (currentSize + chunk.length > MAX_TOTAL_BYTES) {
      const err = new Error('Attachment exceeds 25 MiB limit');
      err.code = 'ATTACHMENT_TOO_LARGE';
      throw err;
    }
    if (input.offset === 0) {
      fs.writeFileSync(blobPath, chunk);
    } else if (chunk.length > 0) {
      fs.appendFileSync(blobPath, chunk);
    }
    const bytesReceived = currentSize + chunk.length;
    if (!input.final) {
      return { uploadId, bytesReceived };
    }
    const full = fs.readFileSync(blobPath);
    return {
      uploadId,
      bytesReceived: full.length,
      part: {
        id: uploadId,
        stagedPartId: uploadId,
        filename: input.filename,
        contentType: input.contentType,
        disposition: input.disposition,
        ...(input.contentId ? { contentId: input.contentId } : {}),
        sizeBytes: full.length,
        sha256: sha256Hex(full),
      },
    };
  }

  mailDraft(input) {
    if (input.resolveContacts === false) {
      return this.#createMailDraft(input);
    }
    const needsLookup = ['to', 'cc', 'bcc'].some(
      (field) =>
        Array.isArray(input[field]) &&
        input[field].some((raw) => {
          const s = String(raw ?? '').trim();
          return s.length > 0 && !s.includes('@');
        }),
    );
    if (!needsLookup) {
      return this.#createMailDraft(input);
    }
    return this.#resolveMailDraftRecipients(input).then((resolution) =>
      resolution.ok ? this.#createMailDraft(resolution.input) : resolution.outcome,
    );
  }

  async #resolveMailDraftRecipients(input) {
    if (!this.db.getAccount(input.accountId)) {
      const err = new Error(`Unknown mail account: ${input.accountId}`);
      err.code = 'ACCOUNT_UNKNOWN';
      throw err;
    }
    const resolveList = async (list) => {
      if (!Array.isArray(list)) return { ok: true, list };
      const out = [];
      for (const raw of list) {
        const s = String(raw ?? '').trim();
        if (!s || s.includes('@')) {
          out.push(raw);
          continue;
        }
        const resolved = await this.#resolveContactEmail(s);
        if (!resolved.ok) {
          return resolved;
        }
        out.push(resolved.email);
      }
      return { ok: true, list: out };
    };
    const next = { ...input };
    for (const field of ['to', 'cc', 'bcc']) {
      if (!Array.isArray(input[field])) continue;
      const res = await resolveList(input[field]);
      if (!res.ok) return res;
      next[field] = res.list;
    }
    return { ok: true, input: next };
  }

  async #searchContactsStrict(query, limit) {
    if (!this.contacts?.search) {
      const err = new Error(
        'Contacts could not be read right now. Ask the person for the email address directly. Nothing was drafted.',
      );
      err.code = 'CONTACTS_UNAVAILABLE';
      err.retryable = false;
      throw err;
    }
    try {
      return (await this.contacts.search(query, limit)) ?? [];
    } catch (cause) {
      this.log?.write('debug', 'contacts search failed', JSON.stringify({ code: cause?.code ?? 'UNKNOWN' }));
      const retryable = Boolean(cause?.retryable || cause?.code === 'UNAVAILABLE');
      const err = new Error(
        retryable
          ? 'Contacts could not be read right now. Retry in a moment or ask the person for the email address directly. Nothing was drafted.'
          : 'Contacts are not available to Mail. Ask the person for the email address directly. Nothing was drafted.',
      );
      err.code = 'CONTACTS_UNAVAILABLE';
      err.retryable = retryable;
      throw err;
    }
  }

  async #resolveContactEmail(said) {
    const query = collapseSpelledName(said);
    const fold = (s) =>
      String(s ?? '')
        .normalize('NFKD')
        .replace(/\p{M}/gu, '')
        .replace(/[.,;:!?]/g, ' ')
        .toLowerCase()
        .replace(/\s+/g, ' ')
        .trim();
    const wanted = fold(query);
    if (!wanted) {
      return { ok: false, outcome: recipientNotFoundOutcome(said) };
    }

    const DIRECT_SEARCH_LIMIT = 20;
    const people = await this.#searchContactsStrict(query, DIRECT_SEARCH_LIMIT);
    const withEmail = (list) =>
      (list ?? [])
        .map((p) => ({
          name: String(p?.name ?? '').trim(),
          otherNames: Array.isArray(p?.otherNames) ? p.otherNames.map((n) => String(n ?? '').trim()) : [],
          emails: (Array.isArray(p?.emails) ? p.emails : [])
            .map((e) => String(typeof e === 'string' ? e : e?.address ?? '').trim())
            .filter((addr) => addr.includes('@')),
        }))
        .filter((p) => p.emails.length > 0);
    const dedupPeople = (list) => {
      const seen = new Set();
      const out = [];
      for (const p of list) {
        const key = `${fold(p.name)}|${p.emails.map((e) => e.toLowerCase()).sort().join(',')}`;
        if (!seen.has(key)) {
          seen.add(key);
          out.push(p);
        }
      }
      return out;
    };

    const candidates = withEmail(people);

    const BOOK_SCAN_LIMIT = 50;

    const exact = candidates.filter(
      (p) => fold(p.name) === wanted || p.otherNames.some((n) => fold(n) === wanted),
    );
    if (exact.length === 1) {
      // Also check the contact book for punctuation/diacritic variants that substring search missed
      // (e.g. "Aino, Korhonen" when querying "Aino Korhonen").
      const all = await this.#searchContactsStrict('', BOOK_SCAN_LIMIT);
      const exactMerged = dedupPeople([
        ...exact,
        ...withEmail(all).filter(
          (p) => fold(p.name) === wanted || p.otherNames.some((n) => fold(n) === wanted),
        ),
      ]);
      if (exactMerged.length > 1) {
        return { ok: false, outcome: recipientAmbiguousOutcome(said, exactMerged) };
      }
      return formatSingleContactEmail(said, exactMerged[0]);
    }
    if (exact.length > 1) {
      return { ok: false, outcome: recipientAmbiguousOutcome(said, exact) };
    }

    if (candidates.length === 1) {
      // Unique non-exact hit: only auto-resolve full whole-token matches when the entire contact
      // book fits under the scan cap with zero close-spelling siblings; otherwise return
      // RECIPIENT_NEAR_MATCH so partial prefixes (e.g. "Al") or capped books (>50 contacts) never
      // silently draft to the wrong person.
      const hit = candidates[0];
      const tokens = wanted.split(' ').filter(Boolean);
      const hitTokens = fold(hit.name).split(' ').filter(Boolean);
      const isWholeTokenMatch =
        tokens.length > 0 && tokens.every((t) => hitTokens.includes(t));
      const all = await this.#searchContactsStrict('', BOOK_SCAN_LIMIT);
      const near = dedupPeople([
        hit,
        ...withEmail(all).filter((p) => isNearNameMatch(wanted, fold(p.name), p.otherNames.map(fold))),
      ]);
      if (near.length > 1) {
        return { ok: false, outcome: recipientAmbiguousOutcome(said, near) };
      }
      if (isWholeTokenMatch && people.length < DIRECT_SEARCH_LIMIT) {
        return formatSingleContactEmail(said, hit);
      }
      return { ok: false, outcome: recipientNearMatchOutcome(said, hit) };
    }
    if (candidates.length > 1) {
      return { ok: false, outcome: recipientAmbiguousOutcome(said, candidates) };
    }

    // No direct search hit: check full contact list (up to BOOK_SCAN_LIMIT) for exact punctuation-folded or near matches.
    const all = await this.#searchContactsStrict('', BOOK_SCAN_LIMIT);
    const allWithEmail = withEmail(all);
    const exactFallback = allWithEmail.filter(
      (p) => fold(p.name) === wanted || p.otherNames.some((n) => fold(n) === wanted),
    );
    if (exactFallback.length === 1) {
      if (all.length < BOOK_SCAN_LIMIT) {
        return formatSingleContactEmail(said, exactFallback[0]);
      }
      return { ok: false, outcome: recipientNearMatchOutcome(said, exactFallback[0]) };
    }
    if (exactFallback.length > 1) {
      return { ok: false, outcome: recipientAmbiguousOutcome(said, exactFallback) };
    }
    const near = dedupPeople(
      allWithEmail.filter((p) => isNearNameMatch(wanted, fold(p.name), p.otherNames.map(fold))),
    );
    if (near.length === 1) {
      return { ok: false, outcome: recipientNearMatchOutcome(said, near[0]) };
    }
    if (near.length > 1) {
      return { ok: false, outcome: recipientAmbiguousOutcome(said, near) };
    }

    return { ok: false, outcome: recipientNotFoundOutcome(said) };
  }

  #createMailDraft(input) {
    const account = this.db.getAccount(input.accountId);
    if (!account) {
      const err = new Error(`Unknown mail account: ${input.accountId}`);
      err.code = 'ACCOUNT_UNKNOWN';
      throw err;
    }
    const requestedIdentity = input.identityId ? this.db.getIdentity(input.identityId) : null;
    const identity =
      requestedIdentity && requestedIdentity.account_id === account.id
        ? requestedIdentity
        : this.db.getDefaultIdentity(account.id);
    const identityId = identity?.id || input.identityId || `id-${account.id}-default`;
    const fromEmail = identity?.email || account.email;
    const safeSenderName = this.resolveAccountSenderName(account, identity);
    const from = safeSenderName ? `${safeSenderName} <${fromEmail}>` : fromEmail;
    const prefs = this.db.getPreferences();

    let inReplyTo = input.inReplyTo ?? undefined;
    let references = input.references ?? undefined;
    if (input.replyToMessageId) {
      const parent = this.db.getMessageById(input.replyToMessageId);
      if (parent?.messageId) {
        inReplyTo = parent.messageId;
        references = [...(parent.references ?? []), parent.messageId];
      }
    }

    const MAX_SERIALIZED_DRAFT_RESPONSE_BYTES = 192 * 1024;
    const parts = [];
    for (const rawPart of input.parts ?? []) {
      const stagedId = rawPart.stagedPartId;
      if (!stagedId || !/^[a-zA-Z0-9_-]{4,64}$/.test(stagedId)) {
        const err = new Error('Attachments must be staged via mail_attachment_stage and referenced by stagedPartId');
        err.code = 'STAGED_PART_REQUIRED';
        throw err;
      }
      const blobPath = `${this.db.blobsDir}/${stagedId}.bin`;
      if (!fs.existsSync(blobPath)) {
        const err = new Error(`Staged attachment not found: ${stagedId}`);
        err.code = 'NOT_FOUND';
        throw err;
      }
      const buf = fs.readFileSync(blobPath);
      parts.push({
        id: stagedId,
        filename: rawPart.filename,
        contentType: rawPart.contentType,
        disposition: rawPart.disposition,
        ...(rawPart.contentId ? { contentId: rawPart.contentId } : {}),
        sizeBytes: buf.length,
        sha256: sha256Hex(buf),
      });
    }

    const hideUserAgent =
      typeof input.hideUserAgent === 'boolean' ? input.hideUserAgent : Boolean(prefs.hideUserAgent);
    const hideTimezone =
      typeof input.hideTimezone === 'boolean' ? input.hideTimezone : Boolean(prefs.hideTimezone);

    const rawTextBody = input.textBody ?? '';
    const isAgentDraft = input.openCompose !== false;
    const textBody = isAgentDraft
      ? normalizeAgentDraftSignOff(rawTextBody, safeSenderName)
      : rawTextBody;
    const htmlBody =
      isAgentDraft && typeof input.htmlBody === 'string'
        ? normalizeAgentDraftHtmlSignOff(input.htmlBody, safeSenderName)
        : input.htmlBody;

    const pinned = canonicalPinnedMessage({
      accountId: account.id,
      identityId,
      ...(account.vaultBindingId ? { vaultBindingId: account.vaultBindingId } : {}),
      from,
      replyTo: input.replyTo ?? identity?.reply_to ?? undefined,
      to: input.to ?? [],
      cc: input.cc ?? [],
      bcc: input.bcc ?? [],
      subject: input.subject ?? '',
      inReplyTo,
      references,
      dispositionNotificationTo: input.dispositionNotificationTo,
      hideUserAgent,
      hideTimezone,
      textBody,
      htmlBody,
      parts,
    });
    const messageDigest = computeMessageDigest(pinned);
    const draftId = input.draftId || `draft-${randomUUID().slice(0, 12)}`;
    const previewResponse = {
      draftId,
      draftVersion: 1,
      sendSnapshot: { ...pinned, draftId, draftVersion: 1, messageDigest },
    };
    if (Buffer.byteLength(JSON.stringify(previewResponse), 'utf8') > MAX_SERIALIZED_DRAFT_RESPONSE_BYTES) {
      const err = new Error('Serialized draft response exceeds 192 KiB App view result budget');
      err.code = 'SNAPSHOT_TOO_LARGE';
      throw err;
    }
    const saved = this.db.saveDraft({
      id: draftId,
      accountId: account.id,
      identityId,
      envelope: {
        from: pinned.from,
        replyTo: pinned.replyTo,
        to: pinned.to,
        cc: pinned.cc,
        bcc: pinned.bcc,
        subject: pinned.subject,
        inReplyTo: pinned.inReplyTo,
        references: pinned.references,
        dispositionNotificationTo: pinned.dispositionNotificationTo,
      },
      hideUserAgent,
      hideTimezone,
      textBody: pinned.textBody,
      htmlBody: pinned.htmlBody ?? null,
      parts: pinned.parts,
      messageDigest,
    });

    this.recordChange('draft_saved', { draftId: saved.id, draftVersion: saved.version });
    if (input.openCompose !== false) {
      this.activeComposeDraft = { draftId: saved.id, draftVersion: saved.version };
      this.recordChange('open_compose', { draftId: saved.id, draftVersion: saved.version });
    }
    const signInEnded = isSignInEndedCode(account.lastErrorCode);
    return {
      draftId: saved.id,
      draftVersion: saved.version,
      undoToken: `draft:${saved.id}`,
      sendSnapshot: {
        ...pinned,
        draftId: saved.id,
        draftVersion: saved.version,
        messageDigest,
      },
      ...(signInEnded
        ? {
            signInEnded: true,
            errorCode: account.lastErrorCode,
            next: signInEndedNext(account),
          }
        : {}),
    };
  }

  mailOpenCompose({ draftId } = {}) {
    const id = typeof draftId === 'string' ? draftId.trim() : '';
    if (!id) {
      this.activeComposeDraft = null;
      this.recordChange('open_compose', { draftId: null });
      return { ok: true, draftId: null };
    }
    const draft = this.db.getDraft(id);
    if (!draft) {
      const err = new Error(`Draft not found: ${id}`);
      err.code = 'DRAFT_NOT_FOUND';
      throw err;
    }
    this.activeComposeDraft = { draftId: draft.id, draftVersion: draft.version };
    this.recordChange('open_compose', { draftId: draft.id, draftVersion: draft.version });
    return { ok: true, draftId: draft.id, draftVersion: draft.version };
  }

  mailDraftGet({ draftId } = {}) {
    const id = String(draftId ?? '').trim();
    if (!id) {
      const err = new Error('draftId is required');
      err.code = 'INVALID_ARGUMENT';
      throw err;
    }
    const draft = this.db.getDraft(id);
    if (!draft) {
      const err = new Error(`Draft not found: ${id}`);
      err.code = 'DRAFT_NOT_FOUND';
      throw err;
    }
    const env = draft.envelope ?? {};
    const stagedParts = (draft.parts ?? []).map((p) => ({
      stagedPartId: p.stagedPartId || p.id,
      filename: p.filename,
      contentType: p.contentType,
      disposition: p.disposition,
      ...(p.contentId ? { contentId: p.contentId } : {}),
      ...(p.sizeBytes != null ? { sizeBytes: p.sizeBytes } : {}),
    }));
    const response = {
      draftId: draft.id,
      draftVersion: draft.version,
      accountId: draft.accountId,
      identityId: draft.identityId,
      to: Array.isArray(env.to) ? env.to : [],
      cc: Array.isArray(env.cc) ? env.cc : [],
      bcc: Array.isArray(env.bcc) ? env.bcc : [],
      subject: env.subject ?? '',
      replyTo: env.replyTo ?? '',
      inReplyTo: env.inReplyTo ?? null,
      references: Array.isArray(env.references) ? env.references : [],
      textBody: draft.textBody ?? '',
      htmlBody: draft.htmlBody ?? null,
      isHtmlMode: Boolean(draft.htmlBody),
      stagedParts,
      updatedAtMs: draft.updatedAtMs,
    };
    const MAX_SERIALIZED_DRAFT_RESPONSE_BYTES = 192 * 1024;
    if (Buffer.byteLength(JSON.stringify(response), 'utf8') > MAX_SERIALIZED_DRAFT_RESPONSE_BYTES) {
      const err = new Error('Serialized draft response exceeds 192 KiB App view result budget');
      err.code = 'SNAPSHOT_TOO_LARGE';
      throw err;
    }
    return response;
  }

  async mailSend(input) {
    // 1. Verify canonical RFC 8785 messageDigest and optional draftVersion match.
    const pinned = canonicalPinnedMessage(input);
    const computed = computeMessageDigest(pinned);
    if (computed !== input.messageDigest) {
      const err = new Error('messageDigest does not match canonical snapshot');
      err.code = 'DISPATCH_SNAPSHOT_MISMATCH';
      throw err;
    }
    let pinnedRemoteBindingId = null;
    let pinnedRemoteMailbox = null;
    let pinnedRemoteUid = null;
    let pinnedRemoteUidValidity = null;
    if (input.draftId) {
      const draft = this.db.getDraft(input.draftId);
      if (draft && input.draftVersion != null && draft.version !== input.draftVersion) {
        const err = new Error('Draft version changed after preview');
        err.code = 'DRAFT_VERSION_MISMATCH';
        throw err;
      }
      if (
        draft &&
        draft.remoteDraftBindingId &&
        draft.remoteMailbox &&
        draft.remoteUid != null &&
        draft.remoteUidValidity != null
      ) {
        pinnedRemoteBindingId = draft.remoteDraftBindingId;
        pinnedRemoteMailbox = draft.remoteMailbox;
        pinnedRemoteUid = draft.remoteUid;
        pinnedRemoteUidValidity = draft.remoteUidValidity;
      }
    }

    // 2. Persist outbox row in SQLite (detaching exact draftVersion, approved vaultBindingId & persisted remote 4-tuple).
    const account = this.db.getAccount(pinned.accountId);
    const pinnedBindingId = pinned.vaultBindingId || account?.vaultBindingId || '';
    const outboxId = `out-${randomUUID().slice(0, 12)}`;
    const rfc822MessageId = generateRfc822MessageId(pinned.from);
    // The corrected message takes the place of the refused one.
    if (input.draftId) this.db.settleFailedOutboxOf(input.draftId);
    const sendAfterMs =
      input.sendAfterMs != null && Number.isFinite(Number(input.sendAfterMs)) && Number(input.sendAfterMs) > 0
        ? Math.floor(Number(input.sendAfterMs))
        : 0;
    this.db.enqueueOutbox({
      id: outboxId,
      accountId: pinned.accountId,
      identityId: pinned.identityId,
      vaultBindingId: pinnedBindingId,
      draftId: input.draftId ?? null,
      draftVersion: input.draftVersion ?? null,
      remoteDraftMailbox: pinnedRemoteMailbox,
      remoteDraftUid: pinnedRemoteUid,
      remoteDraftUidValidity: pinnedRemoteUidValidity,
      remoteDraftBindingId: pinnedRemoteBindingId,
      snapshot: pinned,
      messageDigest: computed,
      recipientOutcomes: initRecipientOutcomes(pinned),
      sendAfterMs,
      rfc822MessageId,
      status: 'queued',
    });

    if (sendAfterMs > Date.now()) {
      if (input.draftId && input.draftVersion != null) {
        this.db.deleteDraftIfVersion(input.draftId, input.draftVersion);
      }
      if (input.draftId && this.activeComposeDraft?.draftId === input.draftId) {
        this.activeComposeDraft = null;
        this.recordChange('close_compose', { draftId: input.draftId });
      }
      this.outbox?.armScheduledTimer?.();
      this.recordChange('mail_scheduled', { outboxId, sendAfterMs, status: 'queued' });
      return {
        outboxId,
        sent: false,
        queuedOffline: false,
        scheduled: true,
        sendAfterMs,
        status: 'queued',
        messageId: rfc822MessageId,
      };
    }

    const result = await this.outbox.dispatchOutboxRow(outboxId);
    if (input.draftId && this.activeComposeDraft?.draftId === input.draftId) {
      this.activeComposeDraft = null;
      this.recordChange('close_compose', { draftId: input.draftId });
    }
    this.recordChange('mail_sent', { outboxId, status: result.status });
    return result;
  }

  #resolveExistingTargetFolder(accountId, targetFolder) {
    const norm = String(targetFolder || '').trim();
    const lower = norm.toLowerCase();
    const direct =
      this.db.getFolderByPath(accountId, norm) ||
      this.db.getFolderBySpecialUse(accountId, lower) ||
      (lower === 'archive' ? this.db.getFolderBySpecialUse(accountId, 'all') : null);
    if (direct) return direct;
    const allFolders = this.db.listFolders(accountId);
    const ciMatch = allFolders.find((f) => {
      const p = String(f.path || '').toLowerCase();
      if (p === lower) return true;
      if (lower === 'trash' && (p === 'deleted items' || p === 'bin' || p.endsWith('/trash') || p.endsWith('/bin'))) {
        return true;
      }
      if (lower === 'archive' && (p.endsWith('/archive') || p.endsWith('/all mail'))) {
        return true;
      }
      return false;
    });
    if (ciMatch) return ciMatch;
    const err = new Error(`Target folder "${norm}" does not exist on account "${accountId}"`);
    err.code = 'FOLDER_NOT_FOUND';
    throw err;
  }

  mailMove({ messageIds, targetFolder }) {
    const resolved = [];
    for (const id of messageIds) {
      const msg = this.db.getMessageById(id);
      if (!msg) continue;
      if (!(Number(msg.uid) > 0)) {
        const err = new Error(`Message "${msg.id}" has a pending local move without a confirmed server UID yet`);
        err.code = 'PENDING_MOVE_UID_UNKNOWN';
        throw err;
      }
      const target = this.#resolveExistingTargetFolder(msg.accountId, targetFolder);
      resolved.push({ msg, target });
    }

    const moved = [];
    const byAccount = new Map();
    const undoToken = `undo-${randomUUID().slice(0, 12)}`;
    const touchedFolders = new Set();

    this.db.db.exec('BEGIN IMMEDIATE');
    try {
      for (const { msg, target } of resolved) {
        // Never copy the source folder's UID onto the destination folder: assign
        // a unique negative local placeholder UID until IMAP MOVE returns uidMap.
        const tempUid = this.db.nextLocalTempUid(target.id);
        this.db.db.prepare('UPDATE messages SET folder_id = ?, uid = ? WHERE id = ?').run(target.id, tempUid, msg.id);
        touchedFolders.add(msg.folderId);
        touchedFolders.add(target.id);
        moved.push(msg.id);

        const key = `${msg.accountId}::${msg.folder}::${target.path}`;
        if (!byAccount.has(key)) {
          const srcFolder = this.db.getFolderByPath(msg.accountId, msg.folder);
          const srcAccount = this.db.getAccount(msg.accountId);
          byAccount.set(key, {
            accountId: msg.accountId,
            sourceBindingId: srcAccount?.vaultBindingId ?? '',
            sourceFolderId: msg.folderId,
            sourceFolder: msg.folder,
            sourceUidValidity: srcFolder?.uid_validity ? Number(srcFolder.uid_validity) : 0,
            targetFolderId: target.id,
            targetFolder: target.path,
            uids: [],
            messageIds: [],
            items: [],
          });
        }
        const batch = byAccount.get(key);
        batch.uids.push(msg.uid);
        batch.messageIds.push(msg.id);
        batch.items.push({
          messageId: msg.id,
          sourceFolderId: msg.folderId,
          sourceUid: msg.uid,
          tempUid,
        });
      }

      for (const batch of byAccount.values()) {
        this.db.recordPendingOp({
          id: `op-${randomUUID().slice(0, 12)}`,
          accountId: batch.accountId,
          opType: 'move',
          payload: batch,
          inverse: {
            opType: 'move',
            sourceFolderId: batch.sourceFolderId,
            sourceFolder: batch.sourceFolder,
            targetFolderId: batch.targetFolderId,
            targetFolder: batch.targetFolder,
            messageIds: batch.messageIds,
            items: batch.items,
            movedUids: {},
          },
          undoToken,
        });
      }

      for (const fid of touchedFolders) {
        this.db.recomputeFolderCounts(fid);
      }
      this.db.db.exec('COMMIT');
    } catch (err) {
      this.db.db.exec('ROLLBACK');
      throw err;
    }

    if (moved.length > 0 && targetFolder !== 'inbox') {
      this.#clearMailNotifications(moved);
    }
    this.recordChange('mail_moved', { count: moved.length, targetFolder });
    return { moved: moved.length, undoToken };
  }

  mailFlag({ messageIds, read, starred }) {
    let updated = 0;
    const undoToken = `undo-${randomUUID().slice(0, 12)}`;
    const byFolder = new Map();

    for (const id of messageIds) {
      const msg = this.db.getMessageById(id);
      if (!msg) continue;
      const prevFlags = [...msg.flags];
      const next = new Set(msg.flags);
      const addFlags = [];
      const removeFlags = [];
      if (read === true) {
        next.add('\\Seen');
        addFlags.push('\\Seen');
      } else if (read === false) {
        next.delete('\\Seen');
        removeFlags.push('\\Seen');
      }
      if (starred === true) {
        next.add('\\Flagged');
        addFlags.push('\\Flagged');
      } else if (starred === false) {
        next.delete('\\Flagged');
        removeFlags.push('\\Flagged');
      }
      this.db.updateMessageFlags(msg.id, [...next]);
      const key = `${msg.accountId}::${msg.folder}`;
      if (!byFolder.has(key)) {
        const srcFolder = this.db.getFolderByPath(msg.accountId, msg.folder);
        const srcAccount = this.db.getAccount(msg.accountId);
        byFolder.set(key, {
          accountId: msg.accountId,
          sourceBindingId: srcAccount?.vaultBindingId ?? '',
          folderPath: msg.folder,
          sourceUidValidity: srcFolder?.uid_validity ? Number(srcFolder.uid_validity) : 0,
          uids: [],
          pendingMessageIds: [],
          addFlags,
          removeFlags,
          inverseItems: [],
        });
      }
      const batch = byFolder.get(key);
      batch.inverseItems.push({ messageId: msg.id, flags: prevFlags });
      if (Number(msg.uid) > 0) {
        batch.uids.push(msg.uid);
      } else {
        batch.pendingMessageIds.push(msg.id);
      }
      updated += 1;
    }

    for (const { inverseItems, ...payload } of byFolder.values()) {
      this.db.recordPendingOp({
        id: `op-${randomUUID().slice(0, 12)}`,
        accountId: payload.accountId,
        opType: 'flag',
        payload,
        inverse: { opType: 'restore_flags', items: inverseItems },
        undoToken,
      });
    }
    if (read === true && updated > 0) {
      this.#clearMailNotifications(messageIds);
    }
    this.recordChange('mail_flagged', { updated });
    return { updated, undoToken };
  }

  mailLabel({ messageIds, add = [], remove = [] }) {
    let updated = 0;
    const undoToken = `undo-${randomUUID().slice(0, 12)}`;
    const addLabels = [...new Set((add ?? []).map((l) => String(l).trim()).filter(Boolean))];
    const removeLabels = [...new Set((remove ?? []).map((l) => String(l).trim()).filter(Boolean))];
    const byFolder = new Map();

    for (const id of messageIds) {
      const msg = this.db.getMessageById(id);
      if (!msg) continue;
      const prevLabels = [...(msg.labels ?? [])];
      const set = new Set(prevLabels);
      for (const l of addLabels) set.add(l);
      for (const l of removeLabels) set.delete(l);
      this.db.updateMessageLabels(msg.id, [...set]);
      const key = `${msg.accountId}::${msg.folder}`;
      if (!byFolder.has(key)) {
        const srcFolder = this.db.getFolderByPath(msg.accountId, msg.folder);
        const srcAccount = this.db.getAccount(msg.accountId);
        byFolder.set(key, {
          accountId: msg.accountId,
          sourceBindingId: srcAccount?.vaultBindingId ?? '',
          folderPath: msg.folder,
          sourceUidValidity: srcFolder?.uid_validity ? Number(srcFolder.uid_validity) : 0,
          uids: [],
          pendingMessageIds: [],
          addLabels,
          removeLabels,
          inverseItems: [],
        });
      }
      const batch = byFolder.get(key);
      batch.inverseItems.push({ messageId: msg.id, labels: prevLabels });
      if (Number(msg.uid) > 0) {
        batch.uids.push(msg.uid);
      } else {
        batch.pendingMessageIds.push(msg.id);
      }
      updated += 1;
    }

    for (const { inverseItems, ...payload } of byFolder.values()) {
      if (payload.addLabels.length === 0 && payload.removeLabels.length === 0) continue;
      this.db.recordPendingOp({
        id: `op-${randomUUID().slice(0, 12)}`,
        accountId: payload.accountId,
        opType: 'label',
        payload,
        inverse: { opType: 'restore_labels', items: inverseItems },
        undoToken,
      });
    }
    this.recordChange('mail_labeled', { updated });
    return { updated, undoToken: updated > 0 && (addLabels.length > 0 || removeLabels.length > 0) ? undoToken : null };
  }

  mailArchive({ messageIds }) {
    return this.mailMove({ messageIds, targetFolder: 'archive' });
  }

  mailDelete({ messageIds }) {
    const realMessageIds = [];
    const draftIds = [];
    for (const id of messageIds ?? []) {
      if (this.db.getMessageById(id)) {
        realMessageIds.push(id);
      } else if (this.db.getDraft(id)) {
        draftIds.push(id);
      }
    }
    const movedRes =
      realMessageIds.length > 0
        ? this.mailMove({ messageIds: realMessageIds, targetFolder: 'trash' })
        : { moved: 0, undoToken: null };
    // One token brings back the messages and the drafts of one call.
    const undoToken = movedRes.undoToken ?? `undo-${randomUUID().slice(0, 12)}`;
    const discardedDrafts = draftIds.filter((draftId) => this.#discardDraft(draftId, undoToken)).length;
    return discardedDrafts > 0 ? { ...movedRes, discardedDrafts, undoToken } : movedRes;
  }

  mailDeletePermanent({ messageIds }) {
    let deleted = 0;
    const byFolder = new Map();
    for (const id of messageIds) {
      const msg = this.db.getMessageById(id);
      if (!msg) continue;
      if (!(Number(msg.uid) > 0)) {
        const err = new Error(
          `Cannot permanently delete message "${msg.id}" before its server UID in "${msg.folder}" is confirmed (sync first)`,
        );
        err.code = 'PENDING_MOVE_UID_UNKNOWN';
        throw err;
      }
      const key = `${msg.accountId}::${msg.folder}`;
      if (!byFolder.has(key)) {
        const srcFolder = this.db.getFolderByPath(msg.accountId, msg.folder);
        const srcAccount = this.db.getAccount(msg.accountId);
        byFolder.set(key, {
          accountId: msg.accountId,
          sourceBindingId: srcAccount?.vaultBindingId ?? '',
          folderId: msg.folderId,
          folderPath: msg.folder,
          sourceUidValidity: srcFolder?.uid_validity ? Number(srcFolder.uid_validity) : 0,
          uids: [],
        });
      }
      byFolder.get(key).uids.push(msg.uid);
    }
    for (const batch of byFolder.values()) {
      deleted += this.db.purgeExpungedUids(batch.folderId, batch.uids);
      this.db.recordPendingOp({
        id: `op-${randomUUID().slice(0, 12)}`,
        accountId: batch.accountId,
        opType: 'delete_permanent',
        payload: {
          sourceBindingId: batch.sourceBindingId,
          folderPath: batch.folderPath,
          sourceUidValidity: batch.sourceUidValidity,
          uids: batch.uids,
        },
      });
    }
    if (deleted > 0) {
      this.#clearMailNotifications(messageIds);
    }
    this.recordChange('mail_deleted_permanent', { deleted });
    return { deleted };
  }

  async mailUnsubscribe({ messageId }) {
    const msg = this.db.getMessageById(messageId);
    if (!msg) {
      const err = new Error('Message not found');
      err.code = 'NOT_FOUND';
      throw err;
    }
    const lu = msg.listUnsubscribe ?? {};
    if (lu.http && lu.oneClick && this.fetchFn) {
      const res = await this.fetchFn(lu.http, {
        method: 'POST',
        headers: { 'content-type': 'application/x-www-form-urlencoded' },
        body: 'List-Unsubscribe=One-Click',
      });
      // A refusal leaves the other ways: the list's website, or an email to it.
      if (!res?.ok) return { unsubscribed: false, method: 'refused', status: res?.status ?? 0, url: lu.http, ...(lu.mailto ? { mailto: lu.mailto } : {}) };
      return { unsubscribed: true, method: 'rfc8058_http_post', status: res.status };
    }
    if (lu.http) {
      return { unsubscribed: false, method: 'link_required', url: lu.http };
    }
    if (lu.mailto) {
      return { unsubscribed: false, method: 'email_required', mailto: lu.mailto };
    }
    return { unsubscribed: false, method: 'none' };
  }

  async mailSetupDiscover({ email }) {
    return await discoverMailConfig(email, { fetchFn: this.fetchFn, dns: this.dns });
  }

  /**
   * Asks the open Mail window to show Settings > Add Account with this address filled in and its servers
   * discovered. The person taps "Sign in with Google" (or the provider's own button) themselves: no sign-in
   * starts here, and nothing is stored.
   */
  mailOpenAddAccount({ email } = {}) {
    const address = typeof email === 'string' ? email.trim() : '';
    if (!isAddress(address)) throw actionError('INVALID_INPUT', 'mail_open_add_account needs one email address');
    this.recordChange('open_add_account', { email: address });
    return { ok: true, email: address };
  }

  #signInOf({ email, provider } = {}) {
    const address = typeof email === 'string' ? email.trim() : '';
    if (!isAddress(address)) throw actionError('INVALID_INPUT', 'mail_sign_in needs one email address');
    const kept = this.#accountOf(address);
    const savedProvider = kept?.providerId && Object.hasOwn(SIGN_IN_PROVIDERS, kept.providerId) ? kept.providerId : null;
    const id = provider || savedProvider || lookupIspdbByDomain(address.split('@')[1])?.providerId;
    if (!Object.hasOwn(SIGN_IN_PROVIDERS, id ?? '')) {
      throw actionError(
        'PROVIDER_UNKNOWN',
        'Mail cannot tell who hosts this address. Name the provider (google, microsoft, yahoo or aol), or use mail_setup_discover.',
      );
    }
    const { imap, smtp } = ISPDB_PROVIDERS[id];
    return { address, id, name: SIGN_IN_PROVIDERS[id], imap, smtp };
  }

  #accountOf(address) {
    const same = (account) => String(account.email || '').trim().toLowerCase() === address.toLowerCase();
    return this.db.listAccounts().find(same);
  }

  /** A short name for a new account that no saved account and no other sign-in under way has. */
  #freeAccountName(address) {
    const underWay = [...this.signInsUnderWay];
    const again = underWay.find(({ email }) => email.toLowerCase() === address.toLowerCase());
    if (again) return again.account;
    const taken = new Set([
      ...this.db.listAccounts().flatMap(({ id, vaultAccountLabel }) => [id, vaultAccountLabel]),
      ...underWay.map(({ account }) => account),
    ]);
    const slug = (text, size = 32) => text.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+/, '').slice(0, size).replace(/-+$/, '');
    const free = (name) => name && !taken.has(name);
    const names = [slug(address.split('@')[0]), slug(address)];
    for (let n = 2; !names.some(free); n += 1) names.push(`${slug(address, 28)}-${n}`);
    return names.find(free);
  }

  /** Starts the provider's sign-in page directly; the sign-in itself is the person's, on that page. */
  async mailSignIn(input) {
    const { address, id, imap, smtp } = this.#signInOf(input);
    const kept = this.#accountOf(address);
    const account = kept?.vaultAccountLabel || this.#freeAccountName(address);
    // Held from here on: another sign-in may be asked for before the machine has answered this one.
    const held = { email: address, account };
    this.signInsUnderWay.add(held);
    let flowId;
    try {
      ({ flowId } = await this.tcp.startSignIn({ signIn: id, account, email: address }));
    } catch (err) {
      this.signInsUnderWay.delete(held);
      throw err;
    }
    const saved = {
      id: kept?.id ?? account,
      email: address,
      displayName: kept?.displayName ?? '',
      color: kept?.color,
      authKind: 'oauth2',
      vaultAccountLabel: account,
      providerId: id,
      imap: { ...imap, username: address },
      smtp: { ...smtp, username: address },
    };
    this.db.addSignIn({ flowId, email: address, account: saved }, MAX_SIGN_INS_KEPT);
    this.#finishSignIn(flowId, saved, held);
    return { email: address, status: 'waiting_for_person', errorCode: null, account, next: 'The person signs in on the provider\'s page. mail_sign_in_status says how it ended.' };
  }

  /** After a restart: takes up the sign-ins that were under way, so each still ends. */
  resumeSignIns() {
    for (const { flowId, status, account } of this.db.listSignIns()) {
      if (status === 'waiting_for_person') this.#finishSignIn(flowId, account);
    }
  }

  stopSignIns() {
    this.stopped = true;
  }

  /** Waits for the end of a sign-in and saves the account, whether or not Mail's window is open. */
  async #finishSignIn(flowId, account, held = { email: account.email, account: account.vaultAccountLabel }) {
    this.signInsUnderWay.add(held);
    try {
      await this.#awaitSignIn(flowId, account);
    } finally {
      this.signInsUnderWay.delete(held);
    }
  }

  async #awaitSignIn(flowId, account) {
    let lost = 0;
    let result = { status: 'waiting' };
    while (result.status === 'waiting') {
      try {
        result = await this.tcp.signInResult(flowId);
        if (this.stopped) return;
        lost = 0;
      } catch (err) {
        if (this.stopped) return;
        lost += 1;
        if (err?.code === 'NOT_FOUND' || lost >= SIGN_IN_LOOKS_LOST) {
          result = { status: 'failed', errorCode: 'lost' };
        } else {
          await new Promise((resolve) => setTimeout(resolve, 1_000));
        }
      }
    }
    try {
      if (result.status === 'connected') {
        await this.mailAccountRegister({ ...account, vaultBindingId: result.bindingId });
      }
      this.db.endSignIn(flowId, result.status === 'connected' ? 'fetching_mail' : result.status, result.errorCode);
    } catch (err) {
      this.db.endSignIn(flowId, 'failed', 'not_saved');
      this.log?.write?.('warn', 'saving a signed-in account failed', JSON.stringify({ error: err?.message ?? String(err) }));
    }
  }

  mailSignInStatus() {
    return { signIns: this.db.listSignIns().map((signIn) => this.#signInStanding(signIn)) };
  }

  /** `connected` only once mail came: until then, what the first fetch met. */
  #signInStanding({ flowId, email, status, errorCode, account }) {
    const standing = (now, code, next) => ({ email, status: now, errorCode: code, ...(next ? { next } : {}) });
    if (status === 'failed') return standing(status, errorCode, 'This sign-in ended. Start again with mail_sign_in.');
    if (status !== 'fetching_mail') return standing(status, errorCode);
    const kept = this.db.getAccount(account.id);
    if (!kept) return standing('failed', 'account_removed', 'The account is no longer in Mail. Start again with mail_sign_in.');
    if (kept.status === 'connected') {
      this.db.endSignIn(flowId, 'connected');
      return standing('connected', null);
    }
    const { server, trouble } = mailServers(kept);
    const next = {
      server_unreachable: `The sign-in worked, but Mail cannot reach ${server}. The person checks the server in Account settings; mail_sync tries again.`,
      server_refused: `${server} refused the sign-in for ${email}. Start again with mail_sign_in; the person signs in with that address.`,
      mail_not_fetched: 'The sign-in worked, but Mail could not fetch mail. The person looks in Account settings; mail_sync tries again.',
    }[trouble];
    return standing(trouble ?? 'fetching_mail', kept.lastErrorCode, next ?? 'The sign-in worked and Mail fetches mail now. Ask again in a moment.');
  }

  async mailSetupPlan({ email, preferredRoute = null, authError = null, providerId = null } = {}) {
    const plan = await mailSetupPlan(email, {
      preferredAuth: preferredRoute,
      discoverFn: (addr) => discoverMailConfig(addr, { fetchFn: this.fetchFn, dns: this.dns }),
    });
    if (authError) {
      return {
        ...plan,
        diagnosis: classifyMailAuthError(authError, {
          providerId: providerId || plan.providerId || null,
          authKind: plan.authMode || null,
          email,
        }),
      };
    }
    return plan;
  }

  #markActivityUndoneByToken(undoToken) {
    if (!undoToken) return;
    try {
      this.db.db
        .prepare('UPDATE mail_agent_activity SET undone_at_ms = ? WHERE undo_token = ? AND undone_at_ms IS NULL')
        .run(Date.now(), undoToken);
    } catch {
      // `mail_agent_activity` table may not be initialized when standing rules are inactive.
    }
  }

  #discardDraft(draftId, undoToken) {
    if (!this.db.discardDraft(draftId, undoToken)) return false;
    if (this.activeComposeDraft?.draftId === draftId) {
      this.activeComposeDraft = null;
      this.recordChange('close_compose', { draftId });
    }
    this.recordChange('draft_deleted', { draftId });
    return true;
  }

  mailUndo({ undoToken }) {
    if (typeof undoToken === 'string' && undoToken.startsWith('draft:')) {
      const draftId = undoToken.slice('draft:'.length).trim();
      const bringBack = `undo-${randomUUID().slice(0, 12)}`;
      if (this.#discardDraft(draftId, bringBack)) {
        this.#markActivityUndoneByToken(undoToken);
        return { undone: true, kind: 'draft', draftId, undoToken: bringBack };
      }
      return { undone: false, reason: 'not_found' };
    }
    const restoredDrafts = this.db.restoreDiscardedDrafts(undoToken);
    for (const draftId of restoredDrafts) this.recordChange('draft_saved', { draftId });
    const ops = this.db.listPendingOpsByUndoToken(undoToken);
    if (!restoredDrafts.length) return ops.length ? this.#undoOps(ops, undoToken) : { undone: false, reason: 'not_found' };
    // The drafts are back, whatever became of the messages: the answer says both.
    return { ...(ops.length ? this.#undoOps(ops, undoToken) : { undone: true }), restoredDrafts };
  }

  #undoOps(ops, undoToken) {
    let undoneCount = 0;
    let deferred = false;
    for (const snap of ops) {
      const op = this.db.getPendingOp(snap.id) ?? snap;
      if (op.status === 'cancelled' || op.status === 'undo_requested') continue;

      if (op.inverse?.opType === 'move') {
        if (op.status === 'pending' && this.db.cancelPendingOp(op.id)) {
          // Move never reached the server: cancel op and restore original (folder_id, uid) locally.
          const touched = new Set();
          this.db.db.exec('BEGIN IMMEDIATE');
          try {
            for (const item of op.inverse.items ?? []) {
              this.db.db
                .prepare('UPDATE messages SET folder_id = ?, uid = ? WHERE id = ?')
                .run(item.sourceFolderId, item.sourceUid, item.messageId);
              touched.add(item.sourceFolderId);
              if (op.inverse.targetFolderId) touched.add(op.inverse.targetFolderId);
            }
            for (const fid of touched) this.db.recomputeFolderCounts(fid);
            this.db.db.exec('COMMIT');
          } catch (err) {
            this.db.db.exec('ROLLBACK');
            throw err;
          }
          undoneCount += 1;
          continue;
        }
        const curOp = this.db.getPendingOp(op.id) ?? op;
        if (curOp.status === 'running' && this.db.markPendingOpUndoRequested(curOp.id)) {
          // Move is currently executing on the server: mark undo_requested so
          // flushPendingOps queues the real inverse move immediately upon completion
          // without corrupting the local row's folder/UID mid-flight.
          undoneCount += 1;
          deferred = true;
          continue;
        }
        if (curOp.status === 'done') {
          const movedUids = curOp.inverse.movedUids || {};
          const targetFolderId = curOp.inverse.targetFolderId;
          const withMappedUid = (curOp.inverse.messageIds || []).filter((mid) => Number(movedUids[mid]) > 0);
          if (withMappedUid.length === 0) {
            return { undone: false, reason: 'UNDO_UID_UNAVAILABLE' };
          }
          // Only reverse rows that are still in this move's target folder with the exact
          // destination UID recorded from COPYUID — never touch relocated or newly-moved rows.
          const reversibleIds = [];
          for (const mid of withMappedUid) {
            const cur = this.db.getMessageById(mid);
            if (!cur) continue;
            if (targetFolderId && cur.folderId !== targetFolderId) continue;
            const expectedUid = Number(movedUids[mid]);
            if (Number(cur.uid) !== expectedUid) continue;
            reversibleIds.push(mid);
          }
          if (reversibleIds.length === 0) {
            return { undone: false, reason: 'UNDO_STALE' };
          }
          // Atomically retire this completed op so the same undo token can never fire twice.
          if (!this.db.markPendingOpUndone(curOp.id)) {
            continue;
          }
          this.mailMove({
            messageIds: reversibleIds,
            targetFolder: curOp.inverse.sourceFolder,
          });
          undoneCount += 1;
          continue;
        }
      }

      if (op.inverse?.opType === 'restore_flags') {
        const items = op.inverse.items ?? [];
        if (op.status === 'pending' && this.db.cancelPendingOp(op.id)) {
          // Flag change never reached the server: cancel op and restore SQLite flags.
          for (const item of items) {
            this.db.updateMessageFlags(item.messageId, item.flags);
          }
          undoneCount += 1;
          continue;
        }
        const curOp = this.db.getPendingOp(op.id) ?? op;
        if (curOp.status === 'running' && this.db.markPendingOpUndoRequested(curOp.id)) {
          undoneCount += 1;
          deferred = true;
          continue;
        }
        if (curOp.status === 'done') {
          if (!this.db.markPendingOpUndone(curOp.id)) continue;
          // Already applied on server: restore SQLite flags AND queue inverse server flag op(s).
          const srcAccount = this.db.getAccount(curOp.accountId);
          for (const item of items) {
            const cur = this.db.getMessageById(item.messageId);
            if (!cur) continue;
            const prevSet = new Set(item.flags);
            const curSet = new Set(cur.flags);
            const addFlags = [...prevSet].filter((f) => !curSet.has(f));
            const removeFlags = [...curSet].filter((f) => !prevSet.has(f));
            this.db.updateMessageFlags(item.messageId, item.flags);
            if (addFlags.length || removeFlags.length) {
              const srcFolder = this.db.getFolderByPath(cur.accountId, cur.folder);
              this.db.recordPendingOp({
                id: `op-${randomUUID().slice(0, 12)}`,
                accountId: cur.accountId,
                opType: 'flag',
                payload: {
                  accountId: cur.accountId,
                  sourceBindingId: srcAccount?.vaultBindingId ?? '',
                  folderPath: cur.folder,
                  sourceUidValidity: srcFolder?.uid_validity ? Number(srcFolder.uid_validity) : 0,
                  uids: Number(cur.uid) > 0 ? [cur.uid] : [],
                  pendingMessageIds: Number(cur.uid) > 0 ? [] : [cur.id],
                  addFlags,
                  removeFlags,
                },
                inverse: {},
                undoToken: null,
              });
            }
          }
          undoneCount += 1;
          continue;
        }
      }

      if (op.inverse?.opType === 'restore_labels') {
        const items = op.inverse.items ?? [];
        if (op.status === 'pending' && this.db.cancelPendingOp(op.id)) {
          for (const item of items) {
            this.db.updateMessageLabels(item.messageId, item.labels ?? []);
          }
          undoneCount += 1;
          continue;
        }
        const curOp = this.db.getPendingOp(op.id) ?? op;
        if (curOp.status === 'running' && this.db.markPendingOpUndoRequested(curOp.id)) {
          undoneCount += 1;
          deferred = true;
          continue;
        }
        if (curOp.status === 'done') {
          if (!this.db.markPendingOpUndone(curOp.id)) continue;
          const srcAccount = this.db.getAccount(curOp.accountId);
          for (const item of items) {
            const cur = this.db.getMessageById(item.messageId);
            if (!cur) continue;
            const prevSet = new Set(item.labels ?? []);
            const curSet = new Set(cur.labels ?? []);
            const addLabels = [...prevSet].filter((l) => !curSet.has(l));
            const removeLabels = [...curSet].filter((l) => !prevSet.has(l));
            this.db.updateMessageLabels(item.messageId, item.labels ?? []);
            if (addLabels.length || removeLabels.length) {
              const srcFolder = this.db.getFolderByPath(cur.accountId, cur.folder);
              this.db.recordPendingOp({
                id: `op-${randomUUID().slice(0, 12)}`,
                accountId: cur.accountId,
                opType: 'label',
                payload: {
                  accountId: cur.accountId,
                  sourceBindingId: srcAccount?.vaultBindingId ?? '',
                  folderPath: cur.folder,
                  sourceUidValidity: srcFolder?.uid_validity ? Number(srcFolder.uid_validity) : 0,
                  uids: Number(cur.uid) > 0 ? [cur.uid] : [],
                  pendingMessageIds: Number(cur.uid) > 0 ? [] : [cur.id],
                  addLabels,
                  removeLabels,
                },
                inverse: {},
                undoToken: null,
              });
            }
          }
          undoneCount += 1;
          continue;
        }
      }
    }

    if (undoneCount > 0) {
      this.#markActivityUndoneByToken(undoToken);
      return { undone: true, ...(deferred ? { deferred: true } : {}) };
    }
    return { undone: false };
  }

  /** The draft of a message in the Outbox. A scheduled one has none any more: it is made again from what was to be sent. */
  #draftOf({ draftId, snapshot }) {
    if (draftId && this.db.getDraft(draftId)) return draftId;
    const { vaultBindingId: _account, from: _from, parts, ...written } = snapshot;
    const draft = this.#createMailDraft({
      ...written,
      ...(draftId ? { draftId } : {}),
      openCompose: false,
      parts: parts.map(({ id, sizeBytes: _size, sha256: _sum, ...part }) => ({ stagedPartId: id, ...part })),
    });
    return draft.draftId;
  }

  async mailOutboxReconcile({ resolveOutboxId = null, resolution = null } = {}) {
    if (resolveOutboxId && resolution) {
      const row = this.db.getOutboxRow(resolveOutboxId);
      if (!row) return { resolved: false, reason: 'not_found' };
      if (resolution === 'to_draft') {
        // Being sent right now: it can no longer be taken back.
        if (row.status === 'sending' || row.status === 'sent') return { resolved: false, reason: row.status };
        const draftId = this.#draftOf(row);
        this.db.updateOutboxStatus(resolveOutboxId, 'drafted');
        this.outbox?.armScheduledTimer?.();
        this.recordChange('outbox_resolved', { outboxId: resolveOutboxId, status: 'drafted' });
        return { resolved: true, outboxId: resolveOutboxId, status: 'drafted', draftId };
      }
      if (resolution === 'retry_rejected' || resolution === 'send_again') {
        // The person asks again after a refusal: every recipient gets another try.
        if (row.status === 'failed') {
          this.db.updateOutboxStatus(resolveOutboxId, 'queued', { sendAfterMs: 0, recipientOutcomes: {}, rejectedRecipients: [] });
        }
        const res = await this.outbox.dispatchOutboxRow(resolveOutboxId, {
          retryRejectedOnly: resolution === 'retry_rejected',
          confirmRebind: row.status === 'paused_rebind',
          allowUncertain: resolution === 'send_again' && row.status === 'uncertain',
        });
        if (res.skippedConcurrent) {
          return { resolved: false, reason: 'claim_failed', ...res };
        }
        this.outbox?.armScheduledTimer?.();
        this.recordChange('outbox_resolved', { outboxId: resolveOutboxId, status: res.status });
        return { resolved: true, ...res };
      }
      this.db.updateOutboxStatus(resolveOutboxId, 'sent');
      this.outbox?.armScheduledTimer?.();
      this.recordChange('outbox_resolved', { outboxId: resolveOutboxId, status: 'sent' });
      return { resolved: true, outboxId: resolveOutboxId, status: 'sent' };
    }
    return { results: await this.outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true }) };
  }

  mailPreferences({ update = null } = {}) {
    if (update && typeof update === 'object') {
      const {
        identitiesByAccount,
        allowRemoteImageSender,
        removeRemoteImageSender,
        ...prefPatch
      } = update;
      if (identitiesByAccount && typeof identitiesByAccount === 'object') {
        for (const [accountId, identities] of Object.entries(identitiesByAccount)) {
          this.db.replaceAccountIdentities(accountId, identities);
        }
      }
      if (allowRemoteImageSender?.accountId && allowRemoteImageSender?.senderAddress) {
        this.db.allowRemoteImageSender(
          allowRemoteImageSender.accountId,
          allowRemoteImageSender.senderAddress,
        );
      }
      if (removeRemoteImageSender?.accountId && removeRemoteImageSender?.senderAddress) {
        this.db.removeRemoteImageSender(
          removeRemoteImageSender.accountId,
          removeRemoteImageSender.senderAddress,
        );
      }
      const prefs = Object.keys(prefPatch).length > 0
        ? this.db.updatePreferences(prefPatch)
        : this.db.getPreferences();
      this.recordChange('preferences_updated', {});
      return {
        preferences: prefs,
        identitiesByAccount: this.db.listAllIdentitiesByAccount(),
        remoteImageAllowlist: this.db.listRemoteImageAllowlist(),
      };
    }
    return {
      preferences: this.db.getPreferences(),
      identitiesByAccount: this.db.listAllIdentitiesByAccount(),
      remoteImageAllowlist: this.db.listRemoteImageAllowlist(),
    };
  }
}

function summarizeMessage(m) {
  return {
    id: m.id,
    occurrenceId: m.occurrenceId,
    threadId: m.threadId,
    accountId: m.accountId,
    folder: m.folder,
    subject: m.subject,
    from: m.from,
    to: m.to,
    dateMs: m.dateMs,
    snippet: m.snippet,
    unread: m.unread,
    starred: m.starred,
    labels: m.labels,
    hasAttachments: m.hasAttachments,
  };
}

function clipAddress(addr) {
  if (!addr || typeof addr !== 'object') return { name: '', address: '' };
  const rawName = String(addr.name ?? '').replace(/[\x00-\x1f\x7f]/g, ' ').trim();
  const rawAddr = String(addr.address ?? '').replace(/[\x00-\x1f\x7f]/g, ' ').trim();
  const nameClip = rawName ? clipJsonBytes(rawName, 512) : { value: '', truncated: false };
  const addrClip = rawAddr ? clipJsonBytes(rawAddr, 512) : { value: '', truncated: false };
  return {
    name: nameClip.value,
    address: addrClip.value,
    ...(nameClip.truncated || addrClip.truncated ? { truncated: true } : {}),
  };
}

function clipJsonBytes(text, maxJsonBytes) {
  const s = String(text ?? '').replace(/[\x00-\x1f\x7f]/g, ' ').trim();
  if (!s) return { value: '-', truncated: false };
  if (Buffer.byteLength(JSON.stringify(s), 'utf8') <= maxJsonBytes) {
    return { value: s, truncated: false };
  }
  let lo = 0;
  let hi = s.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    const candidate = `${s.slice(0, mid)}…`;
    if (Buffer.byteLength(JSON.stringify(candidate), 'utf8') <= maxJsonBytes) {
      lo = mid;
    } else {
      hi = mid - 1;
    }
  }
  return { value: lo > 0 ? `${s.slice(0, lo)}…` : '…', truncated: true };
}

function sliceUtf8Clean(buf, start, end) {
  if (end <= start) return '';
  let cut = Math.min(end, buf.length);
  // Avoid splitting a multi-byte UTF-8 sequence across page boundaries.
  if (cut < buf.length) {
    while (cut > start && (buf[cut] & 0xc0) === 0x80) {
      cut -= 1;
    }
  }
  return buf.subarray(start, cut).toString('utf8');
}

function clip(text, max) {
  const s = String(text ?? '').replace(/[\x00-\x1f\x7f]/g, ' ').trim();
  if (!s) return '-';
  return s.length <= max ? s : `${s.slice(0, max - 1)}…`;
}

function collapseSpelledName(raw) {
  const cleaned = String(raw ?? '').replace(/[.,;:!?]/g, ' ').trim();
  if (!cleaned) return '';
  // Collapse hyphenated single letters (e.g. "V-E-I-K-K-O H-A-L-O-N-E-N" -> "VEIKKO HALONEN").
  const words = cleaned.split(/\s+/).map((token) => {
    const parts = token.split('-').filter(Boolean);
    if (parts.length >= 2 && parts.every((p) => Array.from(p).length === 1 && /\p{L}/u.test(p))) {
      return parts.join('');
    }
    return token;
  });
  // Collapse space-separated single letters (e.g. "V E I K K O" -> "VEIKKO").
  const out = [];
  let buf = [];
  for (const w of words) {
    if (Array.from(w).length === 1 && /\p{L}/u.test(w)) {
      buf.push(w);
    } else {
      if (buf.length >= 2) {
        out.push(buf.join(''));
      } else {
        out.push(...buf);
      }
      buf = [];
      out.push(w);
    }
  }
  if (buf.length >= 2) {
    out.push(buf.join(''));
  } else {
    out.push(...buf);
  }
  return out.join(' ').trim();
}

function uniqueEmails(emails) {
  const seen = new Set();
  const unique = [];
  for (const email of emails ?? []) {
    const key = email.toLowerCase();
    if (!seen.has(key)) {
      seen.add(key);
      unique.push(email);
    }
  }
  return unique;
}

function formatSingleContactEmail(said, person) {
  const unique = uniqueEmails(person.emails);
  if (unique.length > 1) {
    return {
      ok: false,
      outcome: {
        drafted: false,
        status: 'needs_choice',
        code: 'RECIPIENT_AMBIGUOUS',
        query: said,
        candidates: unique.map((email) => ({ name: person.name, email })),
        message: `'${person.name}' has more than one email address (${unique.join(', ')}). Nothing was drafted. Ask with clickable choices (only the addresses, using your question tool; plain text only if no buttons exist), then call mail_draft again with that email address.`,
      },
    };
  }
  return { ok: true, email: unique[0] };
}

function recipientNearMatchOutcome(said, person) {
  const unique = uniqueEmails(person.emails);
  if (unique.length > 1) {
    return {
      drafted: false,
      status: 'needs_choice',
      code: 'RECIPIENT_AMBIGUOUS',
      query: said,
      candidates: unique.map((email) => ({ name: person.name, email })),
      message: `No exact contact named '${said}'; the closest saved contact '${person.name}' has more than one email address (${unique.join(', ')}). Nothing was drafted. Ask with clickable choices (only the addresses, using your question tool; plain text only if no buttons exist), then call mail_draft again with that email address.`,
    };
  }
  return {
    drafted: false,
    status: 'needs_confirmation',
    code: 'RECIPIENT_NEAR_MATCH',
    query: said,
    candidates: [{ name: person.name, email: unique[0] }],
    message: `No contact named '${said}' with an email address; the closest saved contact is '${person.name}' (${unique[0]}). Nothing was drafted. If that is the sole near match and differs only by sound or accent, call mail_draft again with that exact name or email address; otherwise ask with clickable choices (only that address, using your question tool; plain text only if no buttons exist).`,
  };
}

function recipientAmbiguousOutcome(said, people) {
  const shown = people.slice(0, 5);
  const candidates = shown.flatMap((p) =>
    uniqueEmails(p.emails).map((email) => ({ name: p.name, email })),
  );
  const list = shown.map((p) => `${p.name} (${uniqueEmails(p.emails).join(', ')})`).join(', ');
  return {
    drafted: false,
    status: 'needs_choice',
    code: 'RECIPIENT_AMBIGUOUS',
    query: said,
    candidates,
    message: `More than one contact matches '${said}': ${list}. Nothing was drafted. Ask with clickable choices (only the people or addresses, using your question tool; plain text only if no buttons exist), then call mail_draft again with that exact name or email address.`,
  };
}

function recipientNotFoundOutcome(said) {
  return {
    drafted: false,
    status: 'not_found',
    code: 'RECIPIENT_NOT_FOUND',
    query: said,
    candidates: [],
    message: `No saved contact with an email address matches '${said}'. Nothing was drafted. Tell the person nobody in their contacts matched and offer to have the name spelled or ask for their email address.`,
  };
}

function isNearNameMatch(wanted, name, otherNames) {
  if (!wanted) return false;
  const targets = [name, ...otherNames].filter(Boolean);
  const wTokens = wanted.split(' ').filter(Boolean);
  for (const target of targets) {
    if (target.includes(wanted) || wanted.includes(target)) return true;
    const maxDist = Math.max(1, Math.min(2, Math.floor(Math.min(wanted.length, target.length) / 3)));
    if (editDistance(wanted, target) <= maxDist) return true;
    const tTokens = target.split(' ').filter(Boolean);
    if (
      wTokens.length > 0 &&
      wTokens.every((wt) =>
        tTokens.some(
          (tt) =>
            tt.startsWith(wt) ||
            wt.startsWith(tt) ||
            (wt.length >= 3 && tt.length >= 3 && editDistance(wt, tt) <= (Math.min(wt.length, tt.length) >= 5 ? 2 : 1)),
        ),
      )
    ) {
      return true;
    }
  }
  return false;
}

function editDistance(a, b) {
  const al = Array.from(a);
  const bl = Array.from(b);
  const dp = Array.from({ length: bl.length + 1 }, (_, j) => j);
  for (let i = 1; i <= al.length; i += 1) {
    let prev = dp[0];
    dp[0] = i;
    for (let j = 1; j <= bl.length; j += 1) {
      const tmp = dp[j];
      dp[j] = al[i - 1] === bl[j - 1] ? prev : 1 + Math.min(prev, dp[j], dp[j - 1]);
      prev = tmp;
    }
  }
  return dp[bl.length];
}
