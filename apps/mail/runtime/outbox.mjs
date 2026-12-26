// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { randomUUID } from 'node:crypto';
import fs from 'node:fs';
import nodemailer from 'nodemailer';
import { createBrokerImapClient, createBrokerSmtpTransport } from './broker-transport.mjs';
import { classifyMailAuthError, isSignInEndedCode, signInEndedNotice } from './oauth-setup.mjs';

/**
 * Generates a deterministic RFC 5322 Message-ID for an outbox item so
 * crash/restart recovery can check whether it already landed in `\Sent`.
 */
export function generateRfc822MessageId(fromAddress) {
  const match = String(fromAddress || '').match(/@([^>\s]+)/);
  const domain = match ? match[1].toLowerCase() : 'chariox.local';
  return `<${randomUUID()}@${domain}>`;
}

/**
 * Initializes the per-recipient outcome map for a snapshot's recipients.
 */
export function initRecipientOutcomes(snapshot) {
  const map = {};
  for (const raw of allSnapshotRecipients(snapshot)) {
    const addr = extractRawAddress(raw);
    if (addr) map[addr] = { status: 'pending' };
  }
  return map;
}

/**
 * Builds `nodemailer` mail options from a canonical sendSnapshot + local blobs,
 * honoring `hideUserAgent` and `hideTimezone` privacy settings.
 */
export function buildNodemailerOptions(snapshot, { rfc822MessageId, loadPartBytes, envelopeTo = null }) {
  const headers = {};
  if (snapshot.dispositionNotificationTo) {
    headers['Disposition-Notification-To'] = snapshot.dispositionNotificationTo;
  }
  if (!snapshot.hideUserAgent) {
    headers['User-Agent'] = 'Chariox Mail/0.1';
  }
  if (snapshot.hideTimezone) {
    headers['Date'] = new Date().toUTCString().replace('GMT', '+0000');
  }

  const attachments = (snapshot.parts ?? []).map((part) => {
    const content = loadPartBytes(part);
    return {
      filename: part.filename,
      contentType: part.contentType,
      contentDisposition: part.disposition === 'inline' ? 'inline' : 'attachment',
      ...(part.contentId ? { cid: part.contentId } : {}),
      content,
    };
  });

  const mailOptions = {
    from: snapshot.from,
    ...(snapshot.replyTo ? { replyTo: snapshot.replyTo } : {}),
    to: snapshot.to ?? [],
    ...(snapshot.cc?.length ? { cc: snapshot.cc } : {}),
    ...(snapshot.bcc?.length ? { bcc: snapshot.bcc } : {}),
    subject: snapshot.subject ?? '',
    text: snapshot.textBody ?? '',
    ...(snapshot.htmlBody ? { html: snapshot.htmlBody } : {}),
    ...(snapshot.inReplyTo ? { inReplyTo: snapshot.inReplyTo } : {}),
    ...(snapshot.references?.length ? { references: snapshot.references } : {}),
    messageId: rfc822MessageId,
    headers,
    attachments,
    ...(snapshot.hideUserAgent ? { xMailer: false } : {}),
  };

  if (Array.isArray(envelopeTo) && envelopeTo.length > 0) {
    mailOptions.envelope = {
      from: extractRawAddress(snapshot.from),
      to: envelopeTo,
    };
  }

  return mailOptions;
}

function extractRawAddress(header) {
  const match = String(header || '').match(/<([^>]+)>/);
  return (match ? match[1] : String(header || '')).trim().toLowerCase();
}

/**
 * Compiles an RFC 5322 raw MIME buffer using nodemailer's built-in stream transport
 * (used for IMAP `APPEND` into `\Sent` and unit testing).
 */
export async function compileRawMime(mailOptions) {
  const compiler = nodemailer.createTransport({ streamTransport: true, buffer: true, newline: 'windows' });
  const info = await compiler.sendMail(mailOptions);
  return Buffer.isBuffer(info.message) ? info.message : Buffer.from(info.message);
}

/**
 * Detects an ambiguous post-terminator transport drop or timeout where SMTP may
 * already have accepted the message without a final response reaching us.
 * Mid-body drops (`phase === 'in_data_body'` before `\r\n.\r\n`) are known
 * non-delivery and remain retryable; only `phase === 'terminator_sent'` without
 * an explicit SMTP reply is ambiguous (`uncertain`).
 */
export function isAmbiguousDataError(err, phase = 'pre_data') {
  const responseCode = Number(err?.responseCode ?? 0);
  if (responseCode >= 200) return false;
  return phase === 'terminator_sent';
}

/**
 * Classifies an SMTP / network error into retryable (`queued`) vs permanent (`failed`).
 */
export function resolveSendErrorCode(err) {
  const rawCode = String(err?.code ?? '').toUpperCase();
  const msg = String(err?.message ?? '');
  if (rawCode === 'BINDING_MISMATCH' || /BINDING_MISMATCH|does not match expected binding/i.test(msg)) {
    return 'BINDING_MISMATCH';
  }
  if (rawCode === 'ENDPOINT_NOT_BOUND' || /ENDPOINT_NOT_BOUND|is not bound for account/i.test(msg)) {
    return 'ENDPOINT_NOT_BOUND';
  }
  if (rawCode === 'PORT_NOT_ALLOWED' || /PORT_NOT_ALLOWED/i.test(msg)) return 'PORT_NOT_ALLOWED';
  if (rawCode === 'HOST_DENIED' || /HOST_DENIED/i.test(msg)) return 'HOST_DENIED';
  if (rawCode === 'UNSUPPORTED_PORT' || /UNSUPPORTED_PORT/i.test(msg)) return 'UNSUPPORTED_PORT';
  if (rawCode === 'UNSUPPORTED_AUTH_MECHANISM' || /UNSUPPORTED_AUTH_MECHANISM/i.test(msg)) {
    return 'UNSUPPORTED_AUTH_MECHANISM';
  }
  if (rawCode === 'ACCOUNT_UNKNOWN' || /ACCOUNT_UNKNOWN/i.test(msg)) return 'ACCOUNT_UNKNOWN';
  return String(err?.code || (err?.responseCode ? `SMTP_${err.responseCode}` : 'SEND_ERROR'));
}

export function isRetryableSendError(err, phase = 'pre_data') {
  if (isAmbiguousDataError(err, phase)) return false;
  const responseCode = Number(err?.responseCode ?? 0);
  if (responseCode >= 500 && responseCode < 600) return false;
  if (responseCode >= 400 && responseCode < 500) return true;
  const code = resolveSendErrorCode(err).toUpperCase();
  if (
    code === 'EAUTH' ||
    code === 'ENDPOINT_NOT_BOUND' ||
    code === 'ACCOUNT_UNKNOWN' ||
    code === 'PORT_NOT_ALLOWED' ||
    code === 'HOST_DENIED' ||
    code === 'UNSUPPORTED_PORT' ||
    code === 'UNSUPPORTED_AUTH_MECHANISM'
  ) {
    return false;
  }
  return true;
}

function summarizeOutcomes(outcomes) {
  const accepted = [];
  const retryable = [];
  const permanent = [];
  const pending = [];
  for (const [addr, state] of Object.entries(outcomes)) {
    if (state.status === 'accepted') accepted.push(addr);
    else if (state.status === 'rejected_retryable') retryable.push(addr);
    else if (state.status === 'rejected_permanent') permanent.push(addr);
    else pending.push(addr);
  }
  return {
    accepted,
    retryable,
    permanent,
    pending,
    rejected: [...retryable, ...permanent],
  };
}

// What counts is the server that sends, not what the account is called: an account set up by hand may be called after
// another provider and have a server that files nothing.
const SERVERS_THAT_FILE_SENT_MAIL = new Set([
  'smtp.gmail.com', 'smtp.googlemail.com', 'smtp.fastmail.com', 'smtp.mail.me.com', 'smtp.office365.com', 'smtp-mail.outlook.com',
]);

export class MailOutboxService {
  #scheduledTimer = null;

  constructor({ db, tcp, notifications = null, log, onChange, onSent = null, createSmtpTransport = null, createImapClient = null }) {
    this.db = db;
    this.tcp = tcp;
    this.notifications = notifications;
    this.onSent = onSent ?? (() => {});
    this.log = log;
    this.onChange = onChange ?? (() => {});
    this.createSmtpTransport =
      createSmtpTransport ?? ((account, opts) => createBrokerSmtpTransport(this.tcp, account, opts));
    this.createImapClient = createImapClient ?? ((account, opts) => createBrokerImapClient(this.tcp, account, opts));
  }

  /**
   * Arms a single background timer for the earliest pending scheduled-send
   * `queued` outbox row so scheduled mail dispatches automatically when due
   * without manual reconciliation.
   */
  armScheduledTimer() {
    this.stopScheduledTimer();
    let rows = [];
    try {
      rows = this.db.listOutbox();
    } catch {
      return null;
    }
    let earliestMs = Infinity;
    for (const row of rows) {
      if (row.status === 'queued' && Number(row.sendAfterMs) > 0 && Number(row.sendAfterMs) < earliestMs) {
        earliestMs = Number(row.sendAfterMs);
      }
    }
    if (!Number.isFinite(earliestMs)) return null;
    const delayMs = Math.min(Math.max(0, earliestMs - Date.now()), 2_147_483_647);
    const timer = setTimeout(async () => {
      if (this.#scheduledTimer === timer) this.#scheduledTimer = null;
      try {
        await this.reconcileOutbox({ retryQueued: true });
      } catch (err) {
        this.log?.write?.(
          'warn',
          'scheduled outbox timer reconciliation failed',
          JSON.stringify({ error: err?.message ?? String(err) }),
        );
      } finally {
        this.armScheduledTimer();
      }
    }, delayMs);
    timer.unref?.();
    this.#scheduledTimer = timer;
    return earliestMs;
  }

  stopScheduledTimer() {
    if (this.#scheduledTimer) {
      clearTimeout(this.#scheduledTimer);
      this.#scheduledTimer = null;
    }
  }

  /**
   * Reconciles interrupted `sending` rows on startup/reconnect:
   * - Only a first single-recipient attempt (`attempts === 1`, 1 recipient) found
   *   in `\Sent` by deterministic `rfc822MessageId` settles directly to `sent`.
   * - Multi-recipient or retry (`attempts > 1`) attempts with a `\Sent` match
   *   stay `uncertain` (`SENT_COPY_RECIPIENTS_UNVERIFIED`) with per-recipient
   *   outcomes preserved.
   * - Absent from `\Sent` -> `uncertain` (`INTERRUPTED_UNCERTAIN`), never blindly retried.
   * - Durably `queued` rows retry automatically.
   */
  async #withOutboxLock(fn) {
    const prev = this._reconcileLock || Promise.resolve();
    let release;
    const gate = new Promise((r) => {
      release = r;
    });
    this._reconcileLock = prev.then(() => gate);
    await prev;
    try {
      return await fn();
    } finally {
      release();
    }
  }

  async reconcileOutbox({ retryQueued = true, ignoreBackoff = false } = {}) {
    return this.#withOutboxLock(() => this.#reconcileOutboxSerialized({ retryQueued, ignoreBackoff }));
  }

  async #reconcileOutboxSerialized({ retryQueued = true, ignoreBackoff = false } = {}) {
    const rows = this.db.listOutbox(['sending', 'queued', 'partial_failure']);
    const report = [];

    for (const snap of rows) {
      const row = this.db.getOutboxRow(snap.id);
      if (!row) continue;
      if (row.status === 'sending') {
        const alreadySent = await this.#checkAlreadyInSent(row);
        const outcomes = Object.keys(row.recipientOutcomes || {}).length > 0
          ? { ...row.recipientOutcomes }
          : initRecipientOutcomes(row.snapshot);
        const totalRecipients = Object.keys(outcomes).length;
        const isFirstSingle = row.attempts <= 1 && totalRecipients <= 1;

        if (alreadySent && isFirstSingle) {
          for (const addr of Object.keys(outcomes)) {
            outcomes[addr] = { status: 'accepted' };
          }
          const summary = summarizeOutcomes(outcomes);
          this.db.updateOutboxStatus(row.id, 'sent', {
            recipientOutcomes: outcomes,
            acceptedRecipients: summary.accepted,
            rejectedRecipients: [],
            lastErrorCode: null,
          });
          this.db.deleteDraftIfVersion(row.draftId, row.draftVersion);
          report.push({ outboxId: row.id, status: 'sent', recoveredFromSent: true });
          continue;
        }
        if (alreadySent) {
          this.db.updateOutboxStatus(row.id, 'uncertain', {
            recipientOutcomes: outcomes,
            lastErrorCode: 'SENT_COPY_RECIPIENTS_UNVERIFIED',
          });
          report.push({
            outboxId: row.id,
            status: 'uncertain',
            sentCopyFound: true,
            recipientOutcomes: outcomes,
            needsOwnerResolution: true,
          });
          continue;
        }
        this.db.updateOutboxStatus(row.id, 'uncertain', {
          recipientOutcomes: outcomes,
          lastErrorCode: 'INTERRUPTED_UNCERTAIN',
        });
        report.push({ outboxId: row.id, status: 'uncertain', needsOwnerResolution: true });
        continue;
      }

      const nowMs = Date.now();
      const scheduledFuture = row.sendAfterMs > nowMs && row.attempts === 0;
      if (retryQueued && row.status === 'queued' && !scheduledFuture && (ignoreBackoff || nowMs >= row.sendAfterMs)) {
        report.push(await this.#dispatchOutboxRowUnlocked(row.id));
      } else if (
        retryQueued &&
        row.status === 'partial_failure' &&
        (ignoreBackoff || Date.now() >= row.sendAfterMs) &&
        summarizeOutcomes(row.recipientOutcomes).retryable.length > 0
      ) {
        report.push(await this.#dispatchOutboxRowUnlocked(row.id, { retryRejectedOnly: true }));
      } else {
        report.push({
          outboxId: row.id,
          status: row.status,
          ...(scheduledFuture ? { scheduled: true, sendAfterMs: row.sendAfterMs } : {}),
        });
      }
    }

    this.onChange('outbox_reconciled', { count: report.length });
    this.armScheduledTimer();
    return report;
  }

  startAutoReconcile(intervalMs = 30_000) {
    if (this.reconcileTimer) return;
    const stepMs = Math.max(5_000, Number(intervalMs) || 30_000);
    this.reconcileTimer = setInterval(() => {
      const due = this.db.listOutbox(['queued', 'partial_failure']);
      if (due.length === 0) return;
      this.reconcileOutbox({ retryQueued: true }).catch((err) => {
        this.log?.write?.(
          'debug',
          'periodic outbox reconcile failed',
          JSON.stringify({ error: err?.message ?? String(err) }),
        );
      });
    }, stepMs);
    this.reconcileTimer.unref?.();
  }

  stopAutoReconcile() {
    if (this.reconcileTimer) {
      clearInterval(this.reconcileTimer);
      this.reconcileTimer = null;
    }
  }

  /**
   * Sends a single outbox row via `nodemailer` over `BrokerSocket`.
   * Merges per-recipient outcomes across attempts so permanent `5xx` rejects
   * remain visible even after a retryable `4xx` subset retry succeeds.
   */
  async dispatchOutboxRow(outboxId, opts = {}) {
    return this.#withOutboxLock(() => this.#dispatchOutboxRowUnlocked(outboxId, opts));
  }

  async #dispatchOutboxRowUnlocked(
    outboxId,
    { partBlobs = null, retryRejectedOnly = false, confirmRebind = false, allowUncertain = false } = {},
  ) {
    const row = this.db.getOutboxRow(outboxId);
    if (!row) throw new Error(`Unknown outbox row ${outboxId}`);
    const account = this.db.getAccount(row.accountId);
    if (!account) throw new Error(`Unknown account ${row.accountId}`);

    // Pre-dispatch rebind guard: if account's vaultBindingId changed after enqueue,
    // allow auto-send ONLY for OAuth2 accounts where the mail server has already
    // accepted the new binding for the exact same sender address; every other case
    // pauses (`paused_rebind`) with zero SMTP attempts until owner confirms or discards.
    const rebindChanged =
      Boolean(row.vaultBindingId) &&
      Boolean(account.vaultBindingId) &&
      row.vaultBindingId !== account.vaultBindingId;
    const sameSenderAddress =
      extractRawAddress(row.snapshot?.from) === String(account.email || '').trim().toLowerCase();
    const sameAddressVerifiedOauth =
      rebindChanged &&
      account.authKind === 'oauth2' &&
      sameSenderAddress &&
      account.verifiedBindingId === account.vaultBindingId &&
      (account.status === 'connected' || account.status === 'syncing') &&
      !account.lastErrorCode;
    if (!confirmRebind && rebindChanged && !sameAddressVerifiedOauth) {
      // Wait quietly if the renewed OAuth2 binding is still being verified by IMAP sync.
      if (account.authKind === 'oauth2' && sameSenderAddress && account.status === 'syncing' && !account.verifiedBindingId) {
        return {
          outboxId,
          sent: false,
          partial: false,
          queuedOffline: true,
          status: 'queued',
          messageId: row.rfc822MessageId,
        };
      }
      this.db.updateOutboxStatus(outboxId, 'paused_rebind', {
        lastErrorCode: 'ACCOUNT_REBOUND',
      });
      this.onChange('outbox_updated', { outboxId, status: 'paused_rebind' });
      return {
        outboxId,
        sent: false,
        partial: false,
        queuedOffline: false,
        status: 'paused_rebind',
        errorCode: 'ACCOUNT_REBOUND',
        messageId: row.rfc822MessageId,
      };
    }
    const adoptNewBinding = (confirmRebind || sameAddressVerifiedOauth) && Boolean(account.vaultBindingId);

    const outcomes = Object.keys(row.recipientOutcomes || {}).length > 0
      ? structuredClone(row.recipientOutcomes)
      : initRecipientOutcomes(row.snapshot);
    const before = summarizeOutcomes(outcomes);

    // Never re-send to already-accepted or permanently-rejected recipients.
    const attemptRecipients = [...before.pending, ...before.retryable];
    if (attemptRecipients.length === 0) {
      return {
        outboxId,
        sent: before.permanent.length === 0 && before.accepted.length > 0,
        partial: before.accepted.length > 0 && before.permanent.length > 0,
        queuedOffline: false,
        status: row.status,
        accepted: before.accepted,
        rejected: before.rejected,
        recipientOutcomes: outcomes,
        messageId: row.rfc822MessageId,
      };
    }

    const rfc822MessageId = row.rfc822MessageId || generateRfc822MessageId(row.snapshot.from);
    const allowedStatuses = confirmRebind
      ? ['queued', 'paused_rebind', 'partial_failure', 'uncertain']
      : allowUncertain
        ? ['queued', 'partial_failure', 'uncertain']
        : retryRejectedOnly
          ? ['queued', 'partial_failure']
          : ['queued', 'partial_failure'];
    const claimed = this.db.claimOutboxRowForSend(outboxId, {
      allowedStatuses,
      rfc822MessageId,
      recipientOutcomes: outcomes,
      vaultBindingId: adoptNewBinding ? account.vaultBindingId : null,
    });
    if (!claimed) {
      const latest = this.db.getOutboxRow(outboxId);
      return {
        outboxId,
        sent: latest?.status === 'sent',
        partial: latest?.status === 'partial_failure',
        queuedOffline: latest?.status === 'queued',
        status: latest?.status ?? row.status,
        skippedConcurrent: true,
        messageId: latest?.rfc822MessageId ?? rfc822MessageId,
      };
    }

    const isSubsetRetry = attemptRecipients.length < Object.keys(outcomes).length;
    const mailOptions = buildNodemailerOptions(row.snapshot, {
      rfc822MessageId,
      loadPartBytes: (part) => this.#loadPartBytes(part, partBlobs),
      envelopeTo: isSubsetRetry ? attemptRecipients : null,
    });

    const expectedSmtpBindingId = adoptNewBinding ? account.vaultBindingId : row.vaultBindingId || account.vaultBindingId;
    let phase = 'pre_data';
    let mailFromResult = null;
    const observedRcpt = new Map();
    const { transporter, authState } = this.createSmtpTransport(account, {
      expectedBindingId: expectedSmtpBindingId || null,
      onPhaseChange: (next) => {
        phase = next;
      },
      onMailFromOutcome: (res) => {
        mailFromResult = res;
      },
      onRcptOutcome: (addr, detail) => {
        observedRcpt.set(addr, detail);
      },
    });
    try {
      const info = await transporter.sendMail({
        ...mailOptions,
        auth: authState,
      });
      const finalMsgId = info?.messageId || rfc822MessageId;
      const acceptedNow = normalizeRecipientList(info?.accepted);
      const rejectedNow = normalizeRecipientList(info?.rejected);
      const rejectedErrMap = indexRejectedErrors(info?.rejectedErrors);

      for (const addr of acceptedNow) {
        outcomes[addr] = { status: 'accepted' };
      }
      for (const addr of rejectedNow) {
        const detail = rejectedErrMap.get(addr);
        const code = Number(detail?.responseCode ?? 0);
        const isTemp = code >= 400 && code < 500;
        outcomes[addr] = {
          status: isTemp ? 'rejected_retryable' : 'rejected_permanent',
          ...(code ? { smtpCode: code } : {}),
          ...(detail?.message ? { error: detail.message } : {}),
        };
      }
      // If a mock/transport omitted `accepted`, treat targeted non-rejected recipients as accepted.
      if (acceptedNow.length === 0 && rejectedNow.length === 0) {
        for (const addr of attemptRecipients) {
          outcomes[addr] = { status: 'accepted' };
        }
      }

      const after = summarizeOutcomes(outcomes);
      const allDelivered =
        after.pending.length === 0 && after.retryable.length === 0 && after.permanent.length === 0;

      if (!allDelivered) {
        const nextStatus = after.accepted.length > 0 ? 'partial_failure' : after.retryable.length > 0 ? 'queued' : 'failed';
        this.db.updateOutboxStatus(outboxId, nextStatus, {
          rfc822MessageId: finalMsgId,
          recipientOutcomes: outcomes,
          acceptedRecipients: after.accepted,
          rejectedRecipients: after.rejected,
          lastErrorCode:
            after.accepted.length > 0 ? 'PARTIAL_RECIPIENT_REJECTION' : 'ALL_RECIPIENTS_REJECTED',
        });
        this.onChange('outbox_updated', { outboxId, status: nextStatus });
        return {
          outboxId,
          sent: false,
          partial: after.accepted.length > 0,
          queuedOffline: nextStatus === 'queued',
          status: nextStatus,
          accepted: after.accepted,
          rejected: after.rejected,
          recipientOutcomes: outcomes,
          messageId: finalMsgId,
        };
      }

      this.db.updateOutboxStatus(outboxId, 'sent', {
        rfc822MessageId: finalMsgId,
        recipientOutcomes: outcomes,
        acceptedRecipients: after.accepted,
        rejectedRecipients: [],
        lastErrorCode: null,
      });
      // Version-safe draft deletion: local SQLite version guard + complete persisted 4-tuple
      // (remote_draft_binding_id, remote_mailbox, remote_uid, remote_uid_validity) with UIDPLUS check.
      // Never delete a remote draft if any component is missing or if the account was rebound.
      this.db.deleteDraftIfVersion(row.draftId, row.draftVersion);
      const hasCompleteRemoteDraft =
        Boolean(row.remoteDraftBindingId) &&
        Boolean(row.remoteDraftMailbox) &&
        Boolean(row.remoteDraftUid) &&
        Boolean(row.remoteDraftUidValidity);
      const bindingMatchesRemoteDraft =
        hasCompleteRemoteDraft &&
        (!account.vaultBindingId || row.remoteDraftBindingId === account.vaultBindingId);
      if (bindingMatchesRemoteDraft) {
        await this.#bestEffortDeleteRemoteDraft(
          account,
          row.remoteDraftBindingId,
          row.remoteDraftMailbox,
          row.remoteDraftUid,
          row.remoteDraftUidValidity,
        );
      }
      this.onChange('outbox_updated', { outboxId, status: 'sent' });

      await this.#bestEffortAppendSent(
        account,
        expectedSmtpBindingId,
        { ...mailOptions, messageId: finalMsgId },
      );
      this.onSent(account.id);

      return {
        outboxId,
        sent: true,
        partial: false,
        queuedOffline: false,
        status: 'sent',
        accepted: after.accepted,
        rejected: [],
        recipientOutcomes: outcomes,
        messageId: finalMsgId,
      };
    } catch (err) {
      // Atomic kernel socket-auth binding check (`BINDING_MISMATCH`): a same-endpoint
      // rebind occurred between our pre-dispatch check and `tcp.bind_account`. Pause cleanly
      // with zero authenticated SMTP delivery until the owner explicitly confirms.
      if (resolveSendErrorCode(err) === 'BINDING_MISMATCH') {
        this.db.updateOutboxStatus(outboxId, 'paused_rebind', {
          lastErrorCode: 'ACCOUNT_REBOUND',
        });
        this.onChange('outbox_updated', { outboxId, status: 'paused_rebind' });
        return {
          outboxId,
          sent: false,
          partial: false,
          queuedOffline: false,
          status: 'paused_rebind',
          errorCode: 'ACCOUNT_REBOUND',
          messageId: rfc822MessageId,
        };
      }

      const classified = classifyMailAuthError(err, {
        providerId: account.providerId || null,
        authKind: account.authKind || null,
        email: account.email || null,
      });
      const signInEndedCode =
        classified && classified.isAuthError !== false && isSignInEndedCode(classified.code)
          ? classified.code
          : null;

      // RFC 2920 PIPELINING precedence: when MAIL FROM failed (`>= 400` or err.command === 'MAIL FROM'),
      // ignore any pipelined RCPT replies (e.g. `503 need MAIL command`) from this attempt and apply
      // the MAIL FROM reply directly to every recipient targeted in this attempt!
      const mailFromFailed =
        (mailFromResult != null && mailFromResult.code >= 400) ||
        String(err?.command ?? '').toUpperCase() === 'MAIL FROM';

      if (mailFromFailed) {
        const mfCode = Number(mailFromResult?.code || err?.responseCode || 0);
        const mfRetryable = mfCode >= 400 && mfCode < 500;
        const mfErr = mailFromResult?.error || err?.message || `SMTP_${mfCode || 'MAIL_FROM'}`;
        for (const addr of attemptRecipients) {
          outcomes[addr] = {
            status: mfRetryable ? 'rejected_retryable' : 'rejected_permanent',
            ...(mfCode ? { smtpCode: mfCode } : {}),
            error: mfErr,
          };
        }
      } else {
        // MAIL FROM succeeded: apply per-RCPT rejections observed directly on the SMTP stream before DATA
        // so a final DATA error (e.g. 451 or 554) NEVER overwrites RCPT rejections.
        const rcptRejected = new Set();
        for (const [addr, detail] of observedRcpt.entries()) {
          if (detail.status === 'rejected_permanent' || detail.status === 'rejected_retryable') {
            outcomes[addr] = {
              status: detail.status,
              ...(detail.code ? { smtpCode: detail.code } : {}),
              ...(detail.error ? { error: detail.error } : {}),
            };
            rcptRejected.add(addr);
          }
        }

        if (isAmbiguousDataError(err, phase)) {
          const code = String(err?.code || 'DATA_REPLY_LOST');
          const snap = summarizeOutcomes(outcomes);
          this.db.updateOutboxStatus(outboxId, 'uncertain', {
            recipientOutcomes: outcomes,
            acceptedRecipients: snap.accepted,
            rejectedRecipients: snap.rejected,
            lastErrorCode: code,
          });
          this.onChange('outbox_updated', { outboxId, status: 'uncertain' });
          return {
            outboxId,
            sent: false,
            partial: false,
            queuedOffline: false,
            status: 'uncertain',
            recipientOutcomes: outcomes,
            error: err?.message ?? code,
            errorCode: code,
            messageId: rfc822MessageId,
          };
        }

        // Parse per-recipient rejection codes when nodemailer throws an aggregate RCPT error.
        const rejectedErrMap = indexRejectedErrors(err?.rejectedErrors);
        if (rejectedErrMap.size > 0) {
          for (const [addr, detail] of rejectedErrMap.entries()) {
            const code = Number(detail?.responseCode ?? 0);
            const isTemp = code >= 400 && code < 500;
            outcomes[addr] = {
              status: isTemp ? 'rejected_retryable' : 'rejected_permanent',
              ...(code ? { smtpCode: code } : {}),
              ...(detail?.message ? { error: detail.message } : {}),
            };
          }
        } else {
          // An expired or revoked OAuth2 sign-in (535 / EAUTH on AUTH XOAUTH2) is not a recipient
          // bounce: keep the mail queued so verified same-address re-sign-in sends it automatically.
          const oauthSignInEnded =
            account.authKind === 'oauth2' && Boolean(signInEndedCode) && rcptRejected.size === 0;
          const retryable = oauthSignInEnded || isRetryableSendError(err, phase);
          const code = Number(err?.responseCode ?? 0);
          // Apply DATA/connection error ONLY to recipients that were NOT already rejected at RCPT.
          const remainingTargets = attemptRecipients.filter((addr) => !rcptRejected.has(addr));
          for (const addr of remainingTargets) {
            outcomes[addr] = {
              status: retryable ? 'rejected_retryable' : 'rejected_permanent',
              ...(code ? { smtpCode: code } : {}),
              ...(err?.message ? { error: err.message } : {}),
            };
          }
        }
      }

      const after = summarizeOutcomes(outcomes);
      const hasRetryable = after.retryable.length > 0 || after.pending.length > 0;
      if (signInEndedCode) {
        const prev = this.db.getAccount(account.id) ?? account;
        const alreadyEnded = isSignInEndedCode(prev?.lastErrorCode);
        this.db.clearBindingVerified(account.id);
        this.db.setAccountStatus(account.id, 'error', signInEndedCode);
        this.onChange('sync_failed', { accountId: account.id, code: signInEndedCode });
        if (!alreadyEnded && typeof this.notifications?.raise === 'function') {
          try {
            await this.notifications.raise(signInEndedNotice(account, signInEndedCode));
          } catch (notifyErr) {
            this.log?.write?.(
              'warn',
              'sign-in ended notification raise failed',
              JSON.stringify({ accountId: account.id, error: notifyErr?.message ?? String(notifyErr) }),
            );
          }
        }
      }
      const code = signInEndedCode || resolveSendErrorCode(err);
      const nextStatus = after.accepted.length > 0
        ? 'partial_failure'
        : hasRetryable
          ? 'queued'
          : 'failed';
      const backoffMs = hasRetryable ? Math.min(5_000 * 2 ** Math.min(row.attempts, 5), 300_000) : null;

      this.db.updateOutboxStatus(outboxId, nextStatus, {
        recipientOutcomes: outcomes,
        acceptedRecipients: after.accepted,
        rejectedRecipients: after.rejected,
        lastErrorCode: code,
        sendAfterMs: backoffMs ? Date.now() + backoffMs : null,
      });
      this.onChange('outbox_updated', { outboxId, status: nextStatus });
      return {
        outboxId,
        sent: false,
        partial: after.accepted.length > 0,
        queuedOffline: nextStatus === 'queued',
        status: nextStatus,
        accepted: after.accepted,
        rejected: after.rejected,
        recipientOutcomes: outcomes,
        error: err?.message ?? code,
        errorCode: code,
        messageId: rfc822MessageId,
      };
    } finally {
      try {
        transporter.close?.();
      } catch {
        // ignore
      }
    }
  }

  #loadPartBytes(part, partBlobs) {
    if (partBlobs && partBlobs.has(part.id)) {
      return partBlobs.get(part.id);
    }
    const blobPath = `${this.db.blobsDir}/${part.id}.bin`;
    if (fs.existsSync(blobPath)) {
      return fs.readFileSync(blobPath);
    }
    throw Object.assign(new Error(`Missing local blob for part ${part.id}`), {
      code: 'DISPATCH_SNAPSHOT_MISMATCH',
    });
  }

  async #checkAlreadyInSent(row) {
    if (!row.rfc822MessageId) return false;
    const account = this.db.getAccount(row.accountId);
    if (!account) return false;
    // Startup `\Sent` lookup must stay strictly on the attempt's submitting binding.
    if (row.vaultBindingId && account.vaultBindingId && row.vaultBindingId !== account.vaultBindingId) {
      return false;
    }
    const sentFolder = this.db.getFolderBySpecialUse(account.id, 'sent');
    if (!sentFolder) return false;
    const client = this.createImapClient(account, {
      expectedBindingId: row.vaultBindingId || account.vaultBindingId || null,
    });
    try {
      await client.connect();
      const lock = await client.getMailboxLock(sentFolder.path);
      try {
        const matches = await client.search(
          { header: { 'message-id': row.rfc822MessageId } },
          { uid: true },
        );
        return Array.isArray(matches) && matches.length > 0;
      } finally {
        lock.release();
      }
    } catch {
      return false;
    } finally {
      try {
        await client.logout();
      } catch {
        client.close?.();
      }
    }
  }

  async #bestEffortDeleteRemoteDraft(account, expectedBindingId, remoteMailbox, remoteUid, expectedUidValidity) {
    if (!expectedBindingId || !remoteMailbox || !remoteUid || !expectedUidValidity) return;
    const client = this.createImapClient(account, { expectedBindingId });
    try {
      await client.connect();
      // Never issue an unscoped mailbox-wide EXPUNGE when server lacks UIDPLUS.
      if (!client.capabilities?.has?.('UIDPLUS')) {
        return;
      }
      const lock = await client.getMailboxLock(remoteMailbox);
      try {
        const currentUidValidity = Number(client.mailbox?.uidValidity ?? 0);
        if (currentUidValidity === Number(expectedUidValidity)) {
          await client.messageDelete(String(remoteUid), { uid: true });
        }
      } finally {
        lock.release();
      }
    } catch {
      // Best-effort remote draft cleanup.
    } finally {
      try {
        await client.logout();
      } catch {
        client.close?.();
      }
    }
  }

  async #bestEffortAppendSent(account, submittedBindingId, mailOptions) {
    // Re-read current account state right before `\Sent` append: skip if the server
    // files Sent copies by itself, if user disabled
    // Sent uploads (`uploadSentCopy === false`), or if the account was rebound after SMTP accept.
    const latestAccount = this.db.getAccount(account.id);
    if (!latestAccount) return;
    if (
      latestAccount.smtp?.autoSentCopy === true ||
      latestAccount.syncSettings?.uploadSentCopy === false ||
      (latestAccount.syncSettings?.uploadSentCopy !== true &&
        SERVERS_THAT_FILE_SENT_MAIL.has(String(latestAccount.smtp?.host || '').toLowerCase()))
    ) {
      return;
    }
    if (
      submittedBindingId &&
      latestAccount.vaultBindingId &&
      submittedBindingId !== latestAccount.vaultBindingId
    ) {
      return;
    }
    const sentFolder = this.db.getFolderBySpecialUse(latestAccount.id, 'sent');
    if (!sentFolder) return;
    const client = this.createImapClient(latestAccount, {
      expectedBindingId: submittedBindingId || latestAccount.vaultBindingId || null,
    });
    try {
      const { bcc: _bcc, envelope: _env, ...sentMailOptions } = mailOptions;
      const rawMime = await compileRawMime(sentMailOptions);
      await client.connect();
      await client.append(sentFolder.path, rawMime, ['\\Seen']);
    } catch (err) {
      this.log?.write?.(
        'debug',
        'Sent append skipped',
        JSON.stringify({ accountId: account.id, error: err?.message ?? String(err) }),
      );
    } finally {
      try {
        await client.logout();
      } catch {
        client.close?.();
      }
    }
  }
}

function indexRejectedErrors(list) {
  const map = new Map();
  for (const item of Array.isArray(list) ? list : []) {
    const recipient = extractRawAddress(item?.recipient || item?.address || '');
    if (recipient) {
      map.set(recipient, {
        responseCode: Number(item?.responseCode ?? 0),
        message: String(item?.response || item?.message || ''),
      });
    }
  }
  return map;
}

function normalizeRecipientList(list) {
  if (!Array.isArray(list)) return [];
  return list
    .map((entry) => extractRawAddress(typeof entry === 'string' ? entry : entry?.address || String(entry ?? '')))
    .filter(Boolean);
}

function allSnapshotRecipients(snapshot) {
  return [...(snapshot?.to ?? []), ...(snapshot?.cc ?? []), ...(snapshot?.bcc ?? [])].filter(Boolean);
}
