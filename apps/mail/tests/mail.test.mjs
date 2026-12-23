import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { loadUiActionsFromDisk, MailActions } from '../runtime/actions.mjs';
import {
  discoverMailConfig,
  parseAutoconfigXml,
  parseExchangeAutodiscoverXml,
} from '../runtime/autoconfig.mjs';
import {
  createBrokerImapClient,
  createBrokerSmtpTransport,
  decodeChunkedBody,
} from '../runtime/broker-transport.mjs';
import {
  canonicalJson,
  computeMessageDigest,
  computeOccurrenceId,
} from '../runtime/canonical.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { parseMimeWithMailparser, sanitizeHtml } from '../runtime/html-sanitize.mjs';
import {
  MailOutboxService,
  buildNodemailerOptions,
  compileRawMime,
  isAmbiguousDataError,
  isRetryableSendError,
  resolveSendErrorCode,
} from '../runtime/outbox.mjs';
import { MailSyncEngine } from '../runtime/sync-engine.mjs';

function makeTempDir() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-test-'));
}

describe('canonical RFC 8785 & occurrenceId', () => {
  it('computes deterministic digest independent of object key order', () => {
    const a = {
      subject: 'Hello',
      accountId: 'work',
      identityId: 'id-1',
      from: 'a@example.com',
      to: ['b@example.com'],
      cc: [],
      bcc: ['c@example.com'],
      hideUserAgent: true,
      hideTimezone: false,
      textBody: 'Body',
      parts: [],
    };
    const b = {
      parts: [],
      textBody: 'Body',
      hideTimezone: false,
      hideUserAgent: true,
      bcc: ['c@example.com'],
      cc: [],
      to: ['b@example.com'],
      from: 'a@example.com',
      identityId: 'id-1',
      accountId: 'work',
      subject: 'Hello',
      draftId: 'draft-ignored',
      draftVersion: 99,
      messageDigest: 'ignored',
    };
    assert.equal(computeMessageDigest(a), computeMessageDigest(b));
    assert.equal(canonicalJson({ z: 1, a: 2 }), '{"a":2,"z":1}');
  });

  it('scopes evt1 occurrenceId by account, binding, folder, uidValidity, uid, and timestamp', () => {
    const id1 = computeOccurrenceId('work', 'work::INBOX', 100, 7, 'vb-1', 1700000000000);
    const id2 = computeOccurrenceId('work', 'work::Archive', 100, 7, 'vb-1', 1700000000000);
    const id3 = computeOccurrenceId('work', 'work::INBOX', 101, 7, 'vb-1', 1700000000000);
    const id4 = computeOccurrenceId('work', 'work::INBOX', 100, 7, 'vb-2', 1700000000000);
    assert.match(id1, /^evt1\.1700000000000\.[0-9a-f]{64}$/);
    assert.notEqual(id1, id2);
    assert.notEqual(id1, id3);
    assert.notEqual(id1, id4);
    assert.equal(id1, computeOccurrenceId('work', 'work::INBOX', 100, 7, 'vb-1', 1700000000000));
  });
});

describe('Autoconfig 6-step pipeline', () => {
  it('resolves bundled ISPDB providers and flags Proton as unsupported v1', async () => {
    const icloud = await discoverMailConfig('alice@icloud.com', {});
    assert.equal(icloud.found, true);
    assert.equal(icloud.source, 'ispdb');
    assert.equal(icloud.imap.host, 'imap.mail.me.com');

    const proton = await discoverMailConfig('alice@proton.me', {});
    assert.equal(proton.found, false);
    assert.equal(proton.unsupportedV1, true);
  });

  it('parses HTTPS autoconfig XML', async () => {
    const xml = `<?xml version="1.0"?>
      <clientConfig version="1.1">
        <emailProvider id="acme.test">
          <displayName>Acme Mail</displayName>
          <incomingServer type="imap">
            <hostname>imap.acme.test</hostname>
            <port>993</port>
            <socketType>SSL</socketType>
            <authentication>password-cleartext</authentication>
          </incomingServer>
          <outgoingServer type="smtp">
            <hostname>smtp.acme.test</hostname>
            <port>587</port>
            <socketType>STARTTLS</socketType>
            <authentication>password-cleartext</authentication>
          </outgoingServer>
        </emailProvider>
      </clientConfig>`;
    assert.equal(parseAutoconfigXml(xml).imap.host, 'imap.acme.test');

    const discovered = await discoverMailConfig('bob@acme.test', {
      fetchFn: async (url) => ({
        ok: url.includes('autoconfig.acme.test'),
        text: async () => xml,
      }),
    });
    assert.equal(discovered.found, true);
    assert.equal(discovered.source, 'https_autoconfig');
    assert.equal(discovered.smtp.port, 587);
    assert.equal(discovered.smtp.starttls, true);
  });

  it('resolves custom domain via MX ISPDB and RFC 6186 DNS SRV', async () => {
    const customWorkspace = await discoverMailConfig('ceo@customco.example', {
      dns: {
        resolveMx: async () => ({ records: [{ host: 'aspmx.l.google.com', priority: 1 }] }),
      },
    });
    assert.equal(customWorkspace.found, true);
    assert.equal(customWorkspace.source, 'mx_ispdb');
    assert.equal(customWorkspace.providerId, 'google');

    const srvOnly = await discoverMailConfig('user@selfhosted.example', {
      dns: {
        resolveMx: async () => ({ records: [{ host: 'mail.selfhosted.example', priority: 10 }] }),
        resolveSrv: async (name) => {
          if (name === '_imaps._tcp.selfhosted.example') {
            return { records: [{ host: 'imap.selfhosted.example', port: 993, priority: 0, weight: 1 }] };
          }
          if (name === '_submissions._tcp.selfhosted.example') {
            return { records: [{ host: 'smtp.selfhosted.example', port: 465, priority: 0, weight: 1 }] };
          }
          return { records: [] };
        },
      },
    });
    assert.equal(srvOnly.found, true);
    assert.equal(srvOnly.source, 'dns_srv');
    assert.equal(srvOnly.imap.host, 'imap.selfhosted.example');
    assert.equal(srvOnly.smtp.host, 'smtp.selfhosted.example');
  });
});

describe('mailparser MIME parser & HTML sanitizer', () => {
  it('parses multipart mixed/alternative, RFC 2047 subject, attachment, and blocks remote images', async () => {
    const raw = [
      'From: =?UTF-8?B?QWxpY2UgTsO2ZWw=?= <alice@example.test>',
      'To: bob@example.test',
      'Subject: =?UTF-8?Q?Hello_World?=',
      'Message-ID: <m1@example.test>',
      'List-Unsubscribe: <https://list.example.test/unsub>',
      'List-Unsubscribe-Post: List-Unsubscribe=One-Click',
      'MIME-Version: 1.0',
      'Content-Type: multipart/mixed; boundary="b1"',
      '',
      '--b1',
      'Content-Type: multipart/alternative; boundary="alt1"',
      '',
      '--alt1',
      'Content-Type: text/plain; charset=utf-8',
      '',
      'Plain hello body.',
      '--alt1',
      'Content-Type: text/html; charset=utf-8',
      '',
      '<p>Hi <img src="https://tracker.example/pixel.png" onclick="evil()"/><script>alert(1)</script></p>',
      '--alt1--',
      '--b1',
      'Content-Type: application/pdf; name="invoice.pdf"',
      'Content-Disposition: attachment; filename="invoice.pdf"',
      'Content-Transfer-Encoding: base64',
      '',
      Buffer.from('PDF-BYTES').toString('base64'),
      '--b1--',
    ].join('\r\n');

    const parsed = await parseMimeWithMailparser(raw);
    assert.equal(parsed.from.address, 'alice@example.test');
    assert.equal(parsed.subject, 'Hello World');
    assert.equal(parsed.textBody.trim(), 'Plain hello body.');
    assert.equal(parsed.attachments.length, 1);
    assert.equal(parsed.attachments[0].filename, 'invoice.pdf');
    assert.equal(parsed.listUnsubscribe.oneClick, true);

    const safe = sanitizeHtml(parsed.htmlBody, { blockRemoteImages: true });
    assert.equal(safe.blockedRemoteImages, 1);
    assert.ok(!safe.html.includes('<script'));
    assert.ok(!safe.html.includes('onclick'));
    assert.ok(safe.html.includes('data-blocked-src="https://tracker.example/pixel.png"'));
  });
});

describe('nodemailer MIME composition & SQLite outbox crash recovery', () => {
  it('honors hideUserAgent, hideTimezone, inline CID, and strips Bcc in compiled Sent MIME', async () => {
    const snapshot = {
      accountId: 'work',
      identityId: 'id-work-default',
      from: 'Alice <alice@example.test>',
      replyTo: 'replies@example.test',
      to: ['bob@example.test'],
      cc: ['carol@example.test'],
      bcc: ['secret-bcc@example.test'],
      subject: 'Quarterly Report',
      inReplyTo: '<parent@example.test>',
      references: ['<root@example.test>', '<parent@example.test>'],
      hideUserAgent: true,
      hideTimezone: true,
      textBody: 'See attached report.',
      htmlBody: '<p>See <img src="cid:logo@example.test"/></p>',
      parts: [
        {
          id: 'p-inline',
          filename: 'logo.png',
          contentType: 'image/png',
          disposition: 'inline',
          contentId: 'logo@example.test',
          sizeBytes: 4,
          sha256: 'abc',
        },
      ],
    };
    const opts = buildNodemailerOptions(snapshot, {
      rfc822MessageId: '<out-1@example.test>',
      loadPartBytes: () => Buffer.from([0x89, 0x50, 0x4e, 0x47]),
    });
    const { bcc: _bcc, ...sentOpts } = opts;
    const raw = (await compileRawMime(sentOpts)).toString('utf8');
    assert.ok(raw.includes('Message-ID: <out-1@example.test>'));
    assert.ok(raw.includes('In-Reply-To: <parent@example.test>'));
    assert.ok(raw.includes('+0000'));
    assert.ok(!raw.includes('User-Agent:'));
    assert.ok(!raw.includes('X-Mailer:'));
    assert.ok(!raw.includes('secret-bcc@example.test'));
    assert.ok(raw.includes('Content-ID: <logo@example.test>'));
  });

  it('marks interrupted sending without Sent as uncertain, reconciles Sent, and retries only queued rows', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    let sentViaSmtp = 0;

    const fakeImap = () => ({
      connect: async () => {},
      getMailboxLock: async () => ({ release: () => {} }),
      search: async (query) => (query?.header?.['message-id'] === '<already-sent@example.test>' ? [99] : []),
      append: async () => {},
      logout: async () => {},
      close: () => {},
    });
    const fakeSmtp = () => ({
      authState: { user: 'alice@example.test', pass: 'placeholder' },
      transporter: {
        sendMail: async (opts) => {
          sentViaSmtp += 1;
          return { messageId: opts.messageId, accepted: ['bob@example.test'], rejected: [] };
        },
        close: () => {},
      },
    });

    const outbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: fakeSmtp,
      createImapClient: fakeImap,
    });
    const actions = new MailActions({ db, sync: null, outbox, dns: null, fetchFn: null, uiActions: [] });

    await actions.mailAccountRegister({
      id: 'work',
      email: 'alice@example.test',
      vaultAccountLabel: 'work',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 465 },
    });
    db.upsertFolder({ accountId: 'work', path: 'Sent', specialUse: 'sent' });

    db.updatePreferences({ hideUserAgent: true, hideTimezone: true });
    const d1 = actions.mailDraft({
      accountId: 'work',
      to: ['bob@example.test'],
      subject: 'Offline queue test',
      textBody: 'Hi Bob',
    });
    assert.equal(d1.sendSnapshot.hideUserAgent, true);
    assert.equal(d1.sendSnapshot.hideTimezone, true);

    // Row 1: crashed in `sending`, positive Sent match -> `sent`, zero duplicate send.
    db.enqueueOutbox({
      id: 'o-already',
      accountId: 'work',
      identityId: 'id-work-default',
      snapshot: d1.sendSnapshot,
      messageDigest: d1.sendSnapshot.messageDigest,
      rfc822MessageId: '<already-sent@example.test>',
      status: 'sending',
    });
    // Row 2: crashed in `sending`, absent from Sent -> `uncertain` (NO blind duplicate retry!).
    db.enqueueOutbox({
      id: 'o-ambiguous',
      accountId: 'work',
      identityId: 'id-work-default',
      snapshot: d1.sendSnapshot,
      messageDigest: d1.sendSnapshot.messageDigest,
      rfc822MessageId: '<maybe-sent@example.test>',
      status: 'sending',
    });
    // Row 3: durably `queued` offline -> retries and succeeds once.
    db.enqueueOutbox({
      id: 'o-queued',
      accountId: 'work',
      identityId: 'id-work-default',
      snapshot: d1.sendSnapshot,
      messageDigest: d1.sendSnapshot.messageDigest,
      rfc822MessageId: '<queued-offline@example.test>',
      status: 'queued',
    });

    await outbox.reconcileOutbox({ retryQueued: true });
    assert.equal(db.getOutboxRow('o-already').status, 'sent');
    assert.equal(db.getOutboxRow('o-ambiguous').status, 'uncertain');
    assert.equal(db.getOutboxRow('o-queued').status, 'sent');
    assert.equal(sentViaSmtp, 1);

    assert.equal(isAmbiguousDataError({ command: 'CONN', code: 'ECONNECTION' }, 'terminator_sent'), true);
    assert.equal(isRetryableSendError({ command: 'CONN', code: 'ECONNECTION' }, 'terminator_sent'), false);
    assert.equal(isAmbiguousDataError({ command: 'CONN', code: 'ECONNECTION' }, 'in_data_body'), false);
    assert.equal(isRetryableSendError({ command: 'CONN', code: 'ECONNECTION' }, 'in_data_body'), true);
    assert.equal(isAmbiguousDataError({ command: 'CONN', code: 'ECONNECTION' }, 'pre_data'), false);
    assert.equal(isRetryableSendError({ command: 'CONN', code: 'ECONNECTION' }, 'pre_data'), true);
    assert.equal(isAmbiguousDataError({ command: 'DATA', responseCode: 451 }, 'terminator_sent'), false);
    assert.equal(isRetryableSendError({ command: 'DATA', responseCode: 451 }, 'terminator_sent'), true);
    assert.equal(isRetryableSendError({ responseCode: 550 }, 'terminator_sent'), false);
    assert.equal(isRetryableSendError({ code: 'EAUTH' }, 'pre_data'), false);

    // Multi-recipient crash with Sent copy must stay `uncertain` (SENT_COPY_RECIPIENTS_UNVERIFIED).
    const dMulti = actions.mailDraft({
      accountId: 'work',
      to: ['bob@example.test', 'carol@example.test'],
      subject: 'Multi recipient crash test',
      textBody: 'Hi both',
    });
    db.enqueueOutbox({
      id: 'o-multi-sent',
      accountId: 'work',
      identityId: 'id-work-default',
      snapshot: dMulti.sendSnapshot,
      messageDigest: dMulti.sendSnapshot.messageDigest,
      rfc822MessageId: '<already-sent@example.test>',
      status: 'sending',
    });
    await outbox.reconcileOutbox({ retryQueued: false });
    assert.equal(db.getOutboxRow('o-multi-sent').status, 'uncertain');
    assert.equal(db.getOutboxRow('o-multi-sent').lastErrorCode, 'SENT_COPY_RECIPIENTS_UNVERIFIED');

    // Stage a 1.2 MiB attachment in bounded 256 KiB chunks and attach via stagedPartId.
    const bigBuf = Buffer.alloc(1_200_000, 0x41);
    let uploadId = null;
    let stagedPart = null;
    for (let offset = 0; offset < bigBuf.length; offset += 256 * 1024) {
      const slice = bigBuf.subarray(offset, offset + 256 * 1024);
      const isFinal = offset + slice.length >= bigBuf.length;
      const stageRes = actions.mailAttachmentStage({
        ...(uploadId ? { uploadId } : {}),
        filename: 'big-report.bin',
        contentType: 'application/octet-stream',
        disposition: 'attachment',
        offset,
        dataBase64: slice.toString('base64'),
        final: isFinal,
      });
      uploadId = stageRes.uploadId;
      if (isFinal) stagedPart = stageRes.part;
    }
    assert.ok(stagedPart);
    assert.equal(stagedPart.sizeBytes, 1_200_000);
    const bigDraft = actions.mailDraft({
      accountId: 'work',
      to: ['bob@example.test'],
      subject: 'Large staged attachment',
      textBody: 'Attached.',
      parts: [
        {
          stagedPartId: stagedPart.stagedPartId,
          filename: stagedPart.filename,
          contentType: stagedPart.contentType,
          disposition: stagedPart.disposition,
        },
      ],
    });
    assert.equal(bigDraft.sendSnapshot.parts[0].sizeBytes, 1_200_000);
    assert.equal(bigDraft.sendSnapshot.parts[0].sha256, stagedPart.sha256);

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('preserves permanent 5xx rejects across subset retries and protects newer draft versions', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    const seenEnvelopes = [];

    let call = 0;
    const fakeSmtp = () => ({
      authState: { user: 'alice@example.test', pass: 'placeholder' },
      transporter: {
        sendMail: async (opts) => {
          call += 1;
          seenEnvelopes.push(opts.envelope ?? null);
          if (call === 1) {
            return {
              messageId: opts.messageId,
              accepted: ['alice-ok@example.test'],
              rejected: ['bob-temp@example.test', 'carol-perm@example.test'],
              rejectedErrors: [
                { recipient: 'bob-temp@example.test', responseCode: 450, response: '450 Try again later' },
                { recipient: 'carol-perm@example.test', responseCode: 550, response: '550 No such user' },
              ],
            };
          }
          if (call === 2) {
            // Subset retry for bob-temp succeeds with empty `rejected` -> carol-perm MUST stay permanent!
            return {
              messageId: opts.messageId,
              accepted: ['bob-temp@example.test'],
              rejected: [],
            };
          }
          // Offline draft v1 send succeeds later after v2 was autosaved.
          return {
            messageId: opts.messageId,
            accepted: ['dave@example.test'],
            rejected: [],
          };
        },
        close: () => {},
      },
    });
    const fakeImap = () => ({
      connect: async () => {},
      append: async () => {},
      logout: async () => {},
      close: () => {},
    });

    const outbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: fakeSmtp,
      createImapClient: fakeImap,
    });
    const actions = new MailActions({ db, sync: null, outbox, dns: null, fetchFn: null, uiActions: [] });

    await actions.mailAccountRegister({
      id: 'work',
      email: 'alice@example.test',
      vaultAccountLabel: 'work',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 465 },
    });
    db.upsertFolder({ accountId: 'work', path: 'Sent', specialUse: 'sent' });

    const draft = actions.mailDraft({
      accountId: 'work',
      to: ['alice-ok@example.test', 'bob-temp@example.test', 'carol-perm@example.test'],
      subject: 'Mixed 450/550 test',
      textBody: 'Hello all',
    });

    const res1 = await actions.mailSend(draft.sendSnapshot);
    assert.equal(res1.status, 'partial_failure');
    assert.equal(res1.recipientOutcomes['alice-ok@example.test'].status, 'accepted');
    assert.equal(res1.recipientOutcomes['bob-temp@example.test'].status, 'rejected_retryable');
    assert.equal(res1.recipientOutcomes['carol-perm@example.test'].status, 'rejected_permanent');
    assert.ok(db.getDraft(draft.draftId));

    // Retry strictly retryable recipient (bob-temp) -> carol-perm stays rejected_permanent, row stays partial_failure!
    const res2 = await actions.mailOutboxReconcile({
      resolveOutboxId: res1.outboxId,
      resolution: 'retry_rejected',
    });
    assert.deepEqual(seenEnvelopes[1]?.to, ['bob-temp@example.test']);
    assert.equal(res2.status, 'partial_failure');
    assert.equal(res2.sent, false);
    assert.equal(res2.recipientOutcomes['bob-temp@example.test'].status, 'accepted');
    assert.equal(res2.recipientOutcomes['carol-perm@example.test'].status, 'rejected_permanent');
    assert.ok(db.getDraft(draft.draftId));

    // Offline draft v1 queued -> v2 autosaved while offline -> v1 succeeds -> v2 MUST survive!
    const v1 = actions.mailDraft({
      accountId: 'work',
      to: ['dave@example.test'],
      subject: 'Offline edit test v1',
      textBody: 'v1 text',
    });
    const v2 = actions.mailDraft({
      draftId: v1.draftId,
      accountId: 'work',
      to: ['dave@example.test'],
      subject: 'Offline edit test v2',
      textBody: 'v2 newer edits',
    });
    assert.equal(v2.draftVersion, 2);
    db.enqueueOutbox({
      id: 'o-v1',
      accountId: 'work',
      identityId: 'id-work-default',
      draftId: v1.draftId,
      draftVersion: v1.draftVersion,
      snapshot: v1.sendSnapshot,
      messageDigest: v1.sendSnapshot.messageDigest,
      rfc822MessageId: '<v1-offline@example.test>',
      status: 'queued',
    });
    const v1Res = await outbox.dispatchOutboxRow('o-v1');
    assert.equal(v1Res.status, 'sent');
    const survivingDraft = db.getDraft(v1.draftId);
    assert.ok(survivingDraft, 'v2 draft must NOT be deleted when queued v1 completes');
    assert.equal(survivingDraft.version, 2);
    assert.equal(survivingDraft.textBody, 'v2 newer edits');

    // 300 KiB body (or escape-heavy body) exceeding 192 KiB serialized response budget rejected BEFORE saving (zero orphan draft).
    const bigTextBody = 'a'.repeat(210 * 1024);
    assert.throws(
      () =>
        actions.mailDraft({
          draftId: 'draft-never-created',
          accountId: 'work',
          to: ['dave@example.test'],
          subject: 'Oversized draft response',
          textBody: bigTextBody,
        }),
      /SNAPSHOT_TOO_LARGE|192 KiB/,
    );
    assert.equal(db.getDraft('draft-never-created'), null);

    // Inline base64 parts without stagedPartId rejected cleanly.
    assert.throws(
      () =>
        actions.mailDraft({
          accountId: 'work',
          to: ['dave@example.test'],
          subject: 'Unstaged inline part',
          textBody: 'hi',
          parts: [
            { filename: 'a.bin', contentType: 'application/octet-stream', disposition: 'attachment', dataBase64: 'AAAA' },
          ],
        }),
      /STAGED_PART_REQUIRED|stagedPartId/,
    );

    // Mixed RCPT (A 250, B 550) followed by DATA 451 -> B stays rejected_permanent, retry targets A alone!
    const rcptDataOutbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: (_acc, { onPhaseChange, onRcptOutcome }) => ({
        authState: { user: 'alice@example.test', pass: 'placeholder' },
        transporter: {
          sendMail: async () => {
            onRcptOutcome('a-ok@example.test', { code: 250, status: 'passed' });
            onRcptOutcome('b-perm@example.test', { code: 550, status: 'rejected_permanent', error: 'No user' });
            onPhaseChange('data_sent');
            throw Object.assign(new Error('451 Temporary DATA failure'), { responseCode: 451, command: 'DATA' });
          },
          close: () => {},
        },
      }),
      createImapClient: fakeImap,
    });
    const dMixedData = actions.mailDraft({
      accountId: 'work',
      to: ['a-ok@example.test', 'b-perm@example.test'],
      subject: 'RCPT 550 + DATA 451',
      textBody: 'Test',
    });
    db.enqueueOutbox({
      id: 'o-rcpt-data',
      accountId: 'work',
      identityId: 'id-work-default',
      snapshot: dMixedData.sendSnapshot,
      messageDigest: dMixedData.sendSnapshot.messageDigest,
      rfc822MessageId: '<rcpt-data@example.test>',
      status: 'queued',
    });
    const rdRes = await rcptDataOutbox.dispatchOutboxRow('o-rcpt-data');
    assert.equal(rdRes.recipientOutcomes['a-ok@example.test'].status, 'rejected_retryable');
    assert.equal(rdRes.recipientOutcomes['b-perm@example.test'].status, 'rejected_permanent');

    // Mixed RCPT (A 250, B 450) followed by permanent DATA 554 -> A becomes rejected_permanent,
    // B stays rejected_retryable, row stays `queued` (NOT `failed`), and retry targets B alone!
    const rcpt450Envelopes = [];
    let rcpt450Calls = 0;
    const rcpt450Outbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: (_acc, { onPhaseChange, onRcptOutcome }) => ({
        authState: { user: 'alice@example.test', pass: 'placeholder' },
        transporter: {
          sendMail: async (opts) => {
            rcpt450Calls += 1;
            rcpt450Envelopes.push(opts.envelope ?? null);
            if (rcpt450Calls === 1) {
              onRcptOutcome('a-data554@example.test', { code: 250, status: 'passed' });
              onRcptOutcome('b-temp450@example.test', { code: 450, status: 'rejected_retryable', error: 'Try later' });
              onPhaseChange('terminator_sent');
              throw Object.assign(new Error('554 Message rejected'), { responseCode: 554, command: 'DATA' });
            }
            return { messageId: opts.messageId, accepted: ['b-temp450@example.test'], rejected: [] };
          },
          close: () => {},
        },
      }),
      createImapClient: fakeImap,
    });
    const d450554 = actions.mailDraft({
      accountId: 'work',
      to: ['a-data554@example.test', 'b-temp450@example.test'],
      subject: 'RCPT 450 + DATA 554',
      textBody: 'Test',
    });
    db.enqueueOutbox({
      id: 'o-450-554',
      accountId: 'work',
      identityId: 'id-work-default',
      snapshot: d450554.sendSnapshot,
      messageDigest: d450554.sendSnapshot.messageDigest,
      rfc822MessageId: '<450-554@example.test>',
      status: 'queued',
    });
    const r450 = await rcpt450Outbox.dispatchOutboxRow('o-450-554');
    assert.equal(r450.status, 'queued');
    assert.equal(r450.recipientOutcomes['a-data554@example.test'].status, 'rejected_permanent');
    assert.equal(r450.recipientOutcomes['b-temp450@example.test'].status, 'rejected_retryable');
    const r450Retry = await rcpt450Outbox.dispatchOutboxRow('o-450-554', { retryRejectedOnly: true });
    assert.deepEqual(rcpt450Envelopes[1]?.to, ['b-temp450@example.test']);
    assert.equal(r450Retry.status, 'partial_failure');
    assert.equal(r450Retry.recipientOutcomes['b-temp450@example.test'].status, 'accepted');
    assert.equal(r450Retry.recipientOutcomes['a-data554@example.test'].status, 'rejected_permanent');

    // Transaction-wide MAIL FROM 552 before any RCPT settles every targeted recipient to rejected_permanent (`failed`) with server reason and keeps draft.
    const mailFrom552Outbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: () => ({
        authState: { user: 'alice@example.test', pass: 'placeholder' },
        transporter: {
          sendMail: async () => {
            throw Object.assign(new Error('552 Message exceeds fixed maximum message size'), {
              responseCode: 552,
              command: 'MAIL FROM',
            });
          },
          close: () => {},
        },
      }),
      createImapClient: fakeImap,
    });
    const d552 = actions.mailDraft({
      accountId: 'work',
      to: ['x1@example.test', 'x2@example.test'],
      subject: 'MAIL FROM 552 test',
      textBody: 'Too large',
    });
    db.enqueueOutbox({
      id: 'o-mailfrom-552',
      accountId: 'work',
      identityId: 'id-work-default',
      draftId: d552.draftId,
      draftVersion: d552.draftVersion,
      snapshot: d552.sendSnapshot,
      messageDigest: d552.sendSnapshot.messageDigest,
      rfc822MessageId: '<mailfrom-552@example.test>',
      status: 'queued',
    });
    const r552 = await mailFrom552Outbox.dispatchOutboxRow('o-mailfrom-552');
    assert.equal(r552.status, 'failed');
    assert.equal(r552.recipientOutcomes['x1@example.test'].status, 'rejected_permanent');
    assert.equal(r552.recipientOutcomes['x1@example.test'].smtpCode, 552);
    assert.equal(r552.recipientOutcomes['x2@example.test'].status, 'rejected_permanent');
    assert.ok(db.getDraft(d552.draftId), 'draft must be preserved on MAIL FROM 552');

    // RFC 2920 PIPELINING: MAIL FROM 452 followed by pipelined RCPT 503 ("need MAIL command")
    // MUST give MAIL FROM 452 precedence so every targeted recipient stays `rejected_retryable` (`queued`), NOT `failed`!
    const pipelined452Outbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: (_acc, { onMailFromOutcome, onRcptOutcome }) => ({
        authState: { user: 'alice@example.test', pass: 'placeholder' },
        transporter: {
          sendMail: async () => {
            onMailFromOutcome({ code: 452, error: 'Insufficient system storage' });
            onRcptOutcome('p1@example.test', { code: 503, status: 'rejected_permanent', error: 'Error: need MAIL command' });
            onRcptOutcome('p2@example.test', { code: 503, status: 'rejected_permanent', error: 'Error: need MAIL command' });
            throw Object.assign(new Error('452 Insufficient system storage'), {
              responseCode: 452,
              command: 'MAIL FROM',
              rejectedErrors: [
                { recipient: 'p1@example.test', responseCode: 503, response: '503 Error: need MAIL command' },
                { recipient: 'p2@example.test', responseCode: 503, response: '503 Error: need MAIL command' },
              ],
            });
          },
          close: () => {},
        },
      }),
      createImapClient: fakeImap,
    });
    const d452 = actions.mailDraft({
      accountId: 'work',
      to: ['p1@example.test', 'p2@example.test'],
      subject: 'Pipelined MAIL FROM 452 + RCPT 503 test',
      textBody: 'Retry me',
    });
    db.enqueueOutbox({
      id: 'o-pipe-452',
      accountId: 'work',
      identityId: 'id-work-default',
      snapshot: d452.sendSnapshot,
      messageDigest: d452.sendSnapshot.messageDigest,
      rfc822MessageId: '<pipe-452@example.test>',
      status: 'queued',
    });
    const rPipe = await pipelined452Outbox.dispatchOutboxRow('o-pipe-452');
    assert.equal(rPipe.status, 'queued');
    assert.equal(rPipe.recipientOutcomes['p1@example.test'].status, 'rejected_retryable');
    assert.equal(rPipe.recipientOutcomes['p1@example.test'].smtpCode, 452);
    assert.equal(rPipe.recipientOutcomes['p2@example.test'].status, 'rejected_retryable');
    assert.equal(rPipe.recipientOutcomes['p2@example.test'].smtpCode, 452);

    // Offline rebind pause guard: changing vaultBindingId pauses queued row with ZERO SMTP attempts.
    let rebindSmtpCalls = 0;
    const rebindOutbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: () => ({
        authState: { user: 'alice@example.test', pass: 'placeholder' },
        transporter: {
          sendMail: async (opts) => {
            rebindSmtpCalls += 1;
            return { messageId: opts.messageId, accepted: ['bob@example.test'], rejected: [] };
          },
          close: () => {},
        },
      }),
      createImapClient: fakeImap,
    });
    const rebindActions = new MailActions({ db, sync: null, outbox: rebindOutbox, dns: null, fetchFn: null, uiActions: [] });
    await rebindActions.mailAccountRegister({
      id: 'rebind-acc',
      email: 'alice@example.test',
      vaultAccountLabel: 'work',
      vaultBindingId: 'vb-old',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 465 },
    });
    const dRebind = rebindActions.mailDraft({
      accountId: 'rebind-acc',
      to: ['bob@example.test'],
      subject: 'Queued before rebind',
      textBody: 'Wait for confirmation',
    });
    db.enqueueOutbox({
      id: 'o-rebind',
      accountId: 'rebind-acc',
      identityId: 'id-rebind-acc-default',
      vaultBindingId: 'vb-old',
      snapshot: dRebind.sendSnapshot,
      messageDigest: dRebind.sendSnapshot.messageDigest,
      rfc822MessageId: '<rebind-1@example.test>',
      status: 'queued',
    });
    // Owner rebinds account to vb-new while row is queued offline.
    await rebindActions.mailAccountRegister({
      id: 'rebind-acc',
      email: 'alice@example.test',
      vaultAccountLabel: 'work',
      vaultBindingId: 'vb-new',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 465 },
    });
    const pauseRes = await rebindOutbox.dispatchOutboxRow('o-rebind');
    assert.equal(pauseRes.status, 'paused_rebind');
    assert.equal(rebindSmtpCalls, 0);
    assert.equal(db.getOutboxRow('o-rebind').status, 'paused_rebind');
    // Explicit owner confirmation sends once; discard would not send.
    const confirmedRes = await rebindActions.mailOutboxReconcile({
      resolveOutboxId: 'o-rebind',
      resolution: 'send_again',
    });
    assert.equal(confirmedRes.status, 'sent');
    assert.equal(rebindSmtpCalls, 1);

    // Rebind between confirmation (mailDraft pinning vaultBindingId='vb-old') and mailSend:
    // pauses immediately with 0 SMTP attempts and skips cross-account remote draft delete on confirm.
    let remoteDeleteCalls = 0;
    const trackingImap = () => ({
      connect: async () => {},
      capabilities: new Set(['UIDPLUS']),
      mailbox: { uidValidity: 99 },
      getMailboxLock: async () => ({ release: () => {} }),
      messageDelete: async () => {
        remoteDeleteCalls += 1;
      },
      append: async () => {},
      logout: async () => {},
      close: () => {},
    });
    const rebindOutbox2 = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: () => ({
        authState: { user: 'alice@example.test', pass: 'placeholder' },
        transporter: {
          sendMail: async (opts) => {
            rebindSmtpCalls += 1;
            return { messageId: opts.messageId, accepted: ['bob@example.test'], rejected: [] };
          },
          close: () => {},
        },
      }),
      createImapClient: trackingImap,
    });
    const rebindActions2 = new MailActions({ db, sync: null, outbox: rebindOutbox2, dns: null, fetchFn: null, uiActions: [] });
    await rebindActions2.mailAccountRegister({
      id: 'rebind-acc2',
      email: 'alice@example.test',
      vaultAccountLabel: 'work',
      vaultBindingId: 'vb-1',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 465 },
    });
    const confirmedDraft = rebindActions2.mailDraft({
      accountId: 'rebind-acc2',
      to: ['bob@example.test'],
      subject: 'Pinned binding before send',
      textBody: 'Hi',
    });
    assert.equal(confirmedDraft.sendSnapshot.vaultBindingId, 'vb-1');
    assert.equal(
      db.setDraftRemoteTuple(confirmedDraft.draftId, confirmedDraft.draftVersion, {
        bindingId: 'vb-1',
        mailbox: 'Drafts',
        uid: 42,
        uidValidity: 99,
      }),
      true,
    );
    // Rebind happens between approval and mailSend dispatch.
    await rebindActions2.mailAccountRegister({
      id: 'rebind-acc2',
      email: 'alice@example.test',
      vaultAccountLabel: 'work',
      vaultBindingId: 'vb-2',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 465 },
    });
    const beforeSendCalls = rebindSmtpCalls;
    const pausedDirect = await rebindActions2.mailSend(confirmedDraft.sendSnapshot);
    assert.equal(pausedDirect.status, 'paused_rebind');
    assert.equal(rebindSmtpCalls, beforeSendCalls);
    // Confirming "Send with new account" sends once but MUST NOT delete Drafts UID 42 on vb-2!
    const sentAfterRebind = await rebindActions2.mailOutboxReconcile({
      resolveOutboxId: pausedDirect.outboxId,
      resolution: 'send_again',
    });
    assert.equal(sentAfterRebind.status, 'sent');
    assert.equal(rebindSmtpCalls, beforeSendCalls + 1);
    assert.equal(remoteDeleteCalls, 0);

    // Same-endpoint rebind occurring AFTER pre-dispatch comparison and BEFORE socket auth (`BINDING_MISMATCH`):
    // transitions cleanly to `paused_rebind` with zero authenticated SMTP delivery.
    const socketRaceOutbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: (_acc, { expectedBindingId }) => {
        assert.equal(expectedBindingId, 'vb-2');
        return {
          authState: { user: 'alice@example.test', pass: '' },
          transporter: {
            sendMail: async () => {
              throw Object.assign(new Error('Active binding vb-3 does not match expected vb-2'), {
                code: 'BINDING_MISMATCH',
              });
            },
            close: () => {},
          },
        };
      },
      createImapClient: trackingImap,
    });
    const raceActions = new MailActions({ db, sync: null, outbox: socketRaceOutbox, dns: null, fetchFn: null, uiActions: [] });
    const raceDraft = raceActions.mailDraft({
      accountId: 'rebind-acc2',
      to: ['bob@example.test'],
      subject: 'Socket auth rebind race',
      textBody: 'Hi',
    });
    const raceRes = await raceActions.mailSend(raceDraft.sendSnapshot);
    assert.equal(raceRes.status, 'paused_rebind');
    assert.equal(raceRes.errorCode, 'ACCOUNT_REBOUND');

    // Rebind AFTER SMTP acceptance and BEFORE `\Sent` append -> zero append to rebound account B!
    let sentAppendCalls = 0;
    const sentRaceOutbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: () => ({
        authState: { user: 'alice@example.test', pass: 'placeholder' },
        transporter: {
          sendMail: async (opts) => {
            // Rebind account to vb-3 right as SMTP accepts on vb-2!
            await rebindActions2.mailAccountRegister({
              id: 'rebind-acc2',
              email: 'alice@example.test',
              vaultAccountLabel: 'work',
              vaultBindingId: 'vb-3',
              imap: { host: 'localhost', port: 993 },
              smtp: { host: 'localhost', port: 465 },
            });
            return { messageId: opts.messageId, accepted: ['bob@example.test'], rejected: [] };
          },
          close: () => {},
        },
      }),
      createImapClient: () => ({
        connect: async () => {},
        append: async () => {
          sentAppendCalls += 1;
        },
        logout: async () => {},
        close: () => {},
      }),
    });
    db.upsertFolder({ accountId: 'rebind-acc2', path: 'Sent', specialUse: 'sent' });
    const sentRaceActions = new MailActions({ db, sync: null, outbox: sentRaceOutbox, dns: null, fetchFn: null, uiActions: [] });
    const sentRaceDraft = sentRaceActions.mailDraft({
      accountId: 'rebind-acc2',
      to: ['bob@example.test'],
      subject: 'Rebind after SMTP accept before Sent append',
      textBody: 'Confidential body',
    });
    const sentRaceRes = await sentRaceActions.mailSend(sentRaceDraft.sendSnapshot);
    assert.equal(sentRaceRes.status, 'sent');
    assert.equal(sentAppendCalls, 0);

    // Auto-Sent server (`smtp.autoSentCopy: true`) skips App `\Sent` append so exactly one copy exists.
    await sentRaceActions.mailAccountRegister({
      id: 'auto-sent-acc',
      email: 'auto@example.test',
      vaultAccountLabel: 'auto',
      vaultBindingId: 'vb-auto',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 465, autoSentCopy: true },
    });
    db.upsertFolder({ accountId: 'auto-sent-acc', path: 'Sent', specialUse: 'sent' });
    const autoSentDraft = sentRaceActions.mailDraft({
      accountId: 'auto-sent-acc',
      to: ['bob@example.test'],
      subject: 'Auto-Sent policy skip',
      textBody: 'Hi',
    });
    const autoSentRes = await sentRaceActions.mailSend(autoSentDraft.sendSnapshot);
    assert.equal(autoSentRes.status, 'sent');
    assert.equal(sentAppendCalls, 0);

    // Oversized single attachment (> 64 KiB filename) followed by a normal attachment advances cleanly!
    const hugeAttInbox = db.upsertFolder({ accountId: 'rebind-acc2', path: 'INBOX', specialUse: 'inbox', uidValidity: 2 });
    db.upsertMessage(
      {
        id: 'msg-oversized-att',
        occurrenceId: 'evt1.2.hugeatt',
        accountId: 'rebind-acc2',
        folderId: hugeAttInbox.id,
        uid: 88,
        threadId: 'thr-hugeatt',
        subject: 'Oversized attachment metadata test',
        from: { name: 'Sender', address: 'sender@example.test' },
        to: [{ name: 'Bob', address: 'bob@example.test' }],
        dateMs: Date.now(),
        snippet: 'Oversized',
        flags: [],
      },
      { textBody: 'Body', htmlBody: '', rawHeaders: '' },
      [
        {
          id: 'att-giant',
          partId: '1',
          filename: `${'漢"\\'.repeat(20_000)}.pdf`,
          contentType: 'application/pdf',
          sizeBytes: 100,
          sha256: 'abc',
          isInline: false,
        },
        {
          id: 'att-normal',
          partId: '2',
          filename: 'normal-after-giant.pdf',
          contentType: 'application/pdf',
          sizeBytes: 200,
          sha256: 'def',
          isInline: false,
        },
      ],
    );
    const attPg1 = sentRaceActions.mailRead({ messageId: 'msg-oversized-att', attachmentOffset: 0, attachmentLimit: 1 });
    assert.ok(Buffer.byteLength(JSON.stringify(attPg1), 'utf8') <= 192 * 1024);
    assert.equal(attPg1.messages[0].attachments.length, 1);
    assert.equal(attPg1.messages[0].attachments[0].id, 'att-giant');
    assert.equal(attPg1.messages[0].attachments[0].truncated, true);
    assert.equal(attPg1.messages[0].nextAttachmentOffset, 1);
    const attPg2 = sentRaceActions.mailRead({ messageId: 'msg-oversized-att', attachmentOffset: 1, attachmentLimit: 10 });
    assert.equal(attPg2.messages[0].attachments.length, 1);
    assert.equal(attPg2.messages[0].attachments[0].filename, 'normal-after-giant.pdf');
    assert.equal(attPg2.messages[0].nextAttachmentOffset, undefined);

    // Multi-message thread with 2 curtailed messages: each message resumes independently by `messageId`.
    const threadBody1 = 'FIRST-MSG-' + 'X'.repeat(80 * 1024) + '-END1';
    const threadBody2 = 'SECOND-MSG-' + 'Y'.repeat(80 * 1024) + '-END2';
    db.upsertMessage(
      {
        id: 'msg-thr-1',
        occurrenceId: 'evt1.2.thr1',
        accountId: 'rebind-acc2',
        folderId: hugeAttInbox.id,
        uid: 91,
        threadId: 'thr-multi-curtail',
        subject: 'Thread part 1',
        from: { name: 'A', address: 'a@example.test' },
        to: [{ name: 'B', address: 'b@example.test' }],
        dateMs: 1000,
        snippet: 'part 1',
        flags: [],
      },
      { textBody: threadBody1, htmlBody: '', rawHeaders: '' },
      [],
    );
    db.upsertMessage(
      {
        id: 'msg-thr-2',
        occurrenceId: 'evt1.2.thr2',
        accountId: 'rebind-acc2',
        folderId: hugeAttInbox.id,
        uid: 92,
        threadId: 'thr-multi-curtail',
        subject: 'Thread part 2',
        from: { name: 'B', address: 'b@example.test' },
        to: [{ name: 'A', address: 'a@example.test' }],
        dateMs: 2000,
        snippet: 'part 2',
        flags: [],
      },
      { textBody: threadBody2, htmlBody: '', rawHeaders: '' },
      [],
    );
    const thrPg = sentRaceActions.mailRead({ threadId: 'thr-multi-curtail', bodyLimit: 16 * 1024 });
    assert.equal(thrPg.messages.length, 2);
    assert.ok(thrPg.messages[0].nextBodyOffset > 0);
    assert.ok(thrPg.messages[1].nextBodyOffset > 0);
    // Resume each message independently by `messageId` and verify full reconstruction.
    for (const [msgSummary, fullExpected] of [
      [thrPg.messages[0], threadBody1],
      [thrPg.messages[1], threadBody2],
    ]) {
      let acc = msgSummary.textBody;
      let off = msgSummary.nextBodyOffset;
      while (off != null) {
        const cont = sentRaceActions.mailRead({ messageId: msgSummary.id, bodyOffset: off, bodyLimit: 32 * 1024 });
        acc += cont.messages[0].textBody;
        off = cont.messages[0].nextBodyOffset ?? null;
      }
      assert.equal(acc, fullExpected);
    }

    // Oversized single message (both `to` and `cc` heavily populated with multibyte/escape-heavy metadata,
    // plus attachments & large body) fits <= 192 KiB and pages `to` and `cc` independently with zero skips/replays.
    const bigInbox = db.upsertFolder({ accountId: 'rebind-acc', path: 'INBOX', specialUse: 'inbox', uidValidity: 1 });
    const manyTo = Array.from({ length: 100 }, (_, i) => ({
      name: `日本語"\\To ${i} ${'漢'.repeat(100)}`,
      address: `to${i}@example.test`,
    }));
    const manyCc = Array.from({ length: 30 }, (_, i) => ({
      name: `CcUser ${i}`,
      address: `cc${i}@example.test`,
    }));
    const manyAtts = Array.from({ length: 200 }, (_, i) => ({
      id: `att-huge-${i}`,
      partId: String(i + 1),
      filename: `見積書"\\-${i}-${'あ'.repeat(60)}.pdf`,
      contentType: 'application/pdf',
      sizeBytes: 1024,
      sha256: 'abc',
      isInline: false,
    }));
    db.upsertMessage(
      {
        id: 'msg-huge',
        occurrenceId: 'evt1.1.huge',
        accountId: 'rebind-acc',
        folderId: bigInbox.id,
        uid: 77,
        threadId: 'thr-huge',
        subject: 'Huge message',
        from: { name: 'Sender', address: 'sender@example.test' },
        to: manyTo,
        cc: manyCc,
        dateMs: Date.now(),
        snippet: 'Huge',
        flags: [],
      },
      { textBody: 'B"\\漢'.repeat(50 * 1024), htmlBody: '', rawHeaders: '' },
      manyAtts,
    );
    const seenTo = [];
    const seenCc = [];
    let toOff = 0;
    let ccOff = 0;
    let pages = 0;
    while (toOff != null || ccOff != null) {
      pages += 1;
      assert.ok(pages < 20, 'pagination must terminate cleanly');
      const pg = rebindActions.mailRead({
        messageId: 'msg-huge',
        toOffset: toOff ?? manyTo.length,
        toLimit: 100,
        ccOffset: ccOff ?? manyCc.length,
        ccLimit: 100,
        attachmentLimit: 100,
        bodyLimit: 131072,
      });
      assert.ok(Buffer.byteLength(JSON.stringify(pg), 'utf8') <= 192 * 1024);
      const m0 = pg.messages[0];
      if (toOff != null) {
        seenTo.push(...m0.to.map((r) => r.address));
        toOff = m0.nextToOffset ?? null;
      }
      if (ccOff != null) {
        seenCc.push(...m0.cc.map((r) => r.address));
        ccOff = m0.nextCcOffset ?? null;
      }
      if (pages === 1) {
        // Long multibyte `to` is curtailed by byte budget while shorter `cc` emits more entries independently.
        assert.ok(m0.to.length < manyTo.length);
        assert.equal(m0.toTotal, manyTo.length);
        assert.equal(m0.ccTotal, manyCc.length);
        assert.ok(m0.nextBodyOffset > 0);
        assert.ok(m0.nextAttachmentOffset > 0);
      }
    }
    assert.deepEqual(
      seenTo,
      manyTo.map((r) => r.address),
    );
    assert.deepEqual(
      seenCc,
      manyCc.map((r) => r.address),
    );

    // Alternate submission port 2525 is supported; unlisted port 2526 is rejected upfront with UNSUPPORTED_PORT.
    await assert.rejects(
      () =>
        actions.mailAccountRegister({
          id: 'bad-port',
          email: 'bad@example.test',
          vaultAccountLabel: 'bad',
          imap: { host: 'localhost', port: 993 },
          smtp: { host: 'localhost', port: 2526, starttls: true },
        }),
      (err) => err?.code === 'UNSUPPORTED_PORT',
    );
    const port2525Acc = await actions.mailAccountRegister({
      id: 'port2525-acc',
      email: 'p2525@example.test',
      vaultAccountLabel: 'p2525',
      vaultBindingId: 'vb-p1',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 2525, tls: false, starttls: true },
    });
    assert.equal(port2525Acc.account.smtp.port, 2525);

    // Offline pending_ops queued on vb-p1 -> account rebounds to vb-p2 with colliding UIDVALIDITY+UID:
    // flushPendingOps marks the op `stale_binding` with ZERO IMAP mutations on vb-p2!
    const pInbox = db.upsertFolder({ accountId: 'port2525-acc', path: 'INBOX', specialUse: 'inbox', uidValidity: 777 });
    db.upsertMessage(
      {
        id: 'msg-p-1',
        occurrenceId: 'evt.p2525.777.1',
        accountId: 'port2525-acc',
        folderId: pInbox.id,
        uid: 1,
        threadId: 'thr-p1',
        subject: 'Offline delete target',
        from: { name: 'A', address: 'a@example.test' },
        to: [{ name: 'B', address: 'b@example.test' }],
        dateMs: Date.now(),
        snippet: 'delete me',
        flags: [],
      },
      { textBody: 'body', htmlBody: '', rawHeaders: '' },
      [],
    );
    actions.mailDeletePermanent({ messageIds: ['msg-p-1'] });
    await actions.mailAccountRegister({
      id: 'port2525-acc',
      email: 'p2525@example.test',
      vaultAccountLabel: 'p2525',
      vaultBindingId: 'vb-p2',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 2525, tls: false, starttls: true },
    });
    let crossAccountDeletes = 0;
    const guardSync = new MailSyncEngine({
      db,
      tcp: null,
      createImapClient: () => ({
        connect: async () => {},
        mailbox: { uidValidity: 777 },
        getMailboxLock: async () => ({ release: () => {} }),
        messageDelete: async () => {
          crossAccountDeletes += 1;
        },
        logout: async () => {},
        close: () => {},
      }),
    });
    await guardSync.flushPendingOps('port2525-acc');
    assert.equal(crossAccountDeletes, 0);
    assert.equal(db.listPendingOps('port2525-acc').length, 0);

    // Rebind invalidates old cached mailbox/message rows BEFORE exposing vb-p2:
    // attempting to delete/move a stale cached messageId from vb-p1 after rebind fails cleanly (zero mutation).
    const pInbox2 = db.upsertFolder({ accountId: 'port2525-acc', path: 'INBOX', specialUse: 'inbox', uidValidity: 777 });
    db.upsertMessage(
      {
        id: 'msg-from-vb-p2',
        occurrenceId: 'evt.p2525.vb2.777.5',
        accountId: 'port2525-acc',
        folderId: pInbox2.id,
        uid: 5,
        threadId: 'thr-vb2',
        subject: 'Old cached message before rebind to vb-p3',
        from: { name: 'A', address: 'a@example.test' },
        to: [{ name: 'B', address: 'b@example.test' }],
        dateMs: Date.now(),
        snippet: 'old',
        flags: [],
      },
      { textBody: 'old body', htmlBody: '', rawHeaders: '' },
      [],
    );
    await actions.mailAccountRegister({
      id: 'port2525-acc',
      email: 'p2525@example.test',
      vaultAccountLabel: 'p2525',
      vaultBindingId: 'vb-p3',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 2525, tls: false, starttls: true },
    });
    assert.equal(db.getMessageById('msg-from-vb-p2'), null);
    assert.equal(actions.mailDeletePermanent({ messageIds: ['msg-from-vb-p2'] }).deleted, 0);
    assert.equal(db.listPendingOps('port2525-acc').length, 0);

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });
});

describe('SQLite WAL, FTS5, expunge reconciliation & broker transport factories', () => {
  it('indexes, searches FTS5, purges expunged UIDs, and resolves occurrenceId', () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'work',
      email: 'alice@example.test',
      vaultAccountLabel: 'work',
      imap: { host: 'localhost', port: 993 },
      smtp: { host: 'localhost', port: 465 },
    });
    const inbox = db.upsertFolder({ accountId: 'work', path: 'INBOX', specialUse: 'inbox', uidValidity: 42 });
    const occ1 = computeOccurrenceId('work', inbox.id, 42, 10);
    db.upsertMessage(
      {
        id: 'msg-10',
        occurrenceId: occ1,
        accountId: 'work',
        folderId: inbox.id,
        uid: 10,
        threadId: 'thr-1',
        subject: 'Quarterly Budget Approval',
        from: { name: 'CFO', address: 'cfo@example.test' },
        to: [{ name: 'Alice', address: 'alice@example.test' }],
        dateMs: Date.now(),
        snippet: 'Please review Q4 numbers',
        flags: [],
      },
      { textBody: 'Attached is the quarterly budget forecast.', htmlBody: '', rawHeaders: '' },
      [],
    );

    assert.equal(db.searchMessages({ query: 'quarterly forecast' }).length, 1);
    assert.equal(db.getMessageByOccurrenceId(occ1).id, 'msg-10');

    // Expunge UID 10 -> removes from messages, message_bodies, and messages_fts atomically.
    assert.equal(db.purgeExpungedUids(inbox.id, [10]), 1);
    assert.equal(db.searchMessages({ query: 'quarterly' }).length, 0);
    assert.equal(db.getMessageById('msg-10'), null);
    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('constructs ImapFlow and nodemailer broker transports cleanly', () => {
    const account = {
      id: 'work',
      email: 'alice@example.test',
      authKind: 'app_password',
      vaultAccountLabel: 'work',
      imap: { host: 'imap.example.test', port: 993, tls: true, starttls: false },
      smtp: { host: 'smtp.example.test', port: 465, tls: true, starttls: false },
    };
    const mockTcp = { createConnection: () => {}, connectTls: () => {} };
    const imap = createBrokerImapClient(mockTcp, account);
    const smtp = createBrokerSmtpTransport(mockTcp, account);
    assert.equal(typeof imap.connect, 'function');
    assert.equal(typeof smtp.transporter.sendMail, 'function');
    assert.equal(typeof MailSyncEngine, 'function');
  });

  it('survives a socket failure after connect: the IMAP client always has an error listener', () => {
    const account = {
      id: 'work',
      email: 'alice@example.test',
      authKind: 'app_password',
      vaultAccountLabel: 'work',
      imap: { host: 'imap.example.test', port: 993, tls: true, starttls: false },
      smtp: { host: 'smtp.example.test', port: 465, tls: true, starttls: false },
    };
    const imap = createBrokerImapClient({ createConnection: () => {}, connectTls: () => {} }, account);
    // An 'error' event with no listener throws out of the worker and ends every Mail call in flight.
    assert.doesNotThrow(() => imap.emit('error', new Error('tcp.read failed')));
  });

  it('exposes raw UiActionDeclaration array via viewActions and classifies wrapped broker policy errors as permanent', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    const appRoot = path.resolve(path.dirname(new URL(import.meta.url).pathname), '..');
    const uiActions = loadUiActionsFromDisk(appRoot);
    const actions = new MailActions({ db, sync: null, outbox: null, dns: null, fetchFn: null, uiActions });

    const exposed = actions.viewActions();
    assert.ok(Array.isArray(exposed), 'view_actions must return a raw UiActionDeclaration array for AV3 backend_view');
    const names = new Set(exposed.map((a) => a.name));
    for (const required of [
      'mail_accounts',
      'mail_account_register',
      'mail_account_remove',
      'mail_folders',
      'mail_sync',
      'mail_search',
      'mail_read',
      'mail_draft',
      'mail_send',
      'mail_undo',
      'mail_outbox_reconcile',
      'mail_preferences',
      'mail_delete_permanent',
      'mail_unsubscribe',
    ]) {
      assert.ok(names.has(required), `Missing UI action ${required}`);
    }

    // Disabling specific actions in Settings hides them from agent view_actions immediately.
    actions.mailPreferences({ update: { disabledAgentActions: ['mail_delete', 'mail_account_remove'] } });
    const filteredNames = new Set(actions.viewActions().map((a) => a.name));
    assert.equal(filteredNames.has('mail_delete'), false);
    assert.equal(filteredNames.has('mail_account_remove'), false);
    assert.equal(filteredNames.has('mail_read'), true);
    assert.deepEqual(actions.viewState().disabledAgentActions, ['mail_account_remove', 'mail_delete']);
    // Re-enabling restores them cleanly.
    actions.mailPreferences({ update: { disabledAgentActions: [] } });
    assert.equal(actions.viewActions().length, exposed.length);

    const wrappedUnbound = Object.assign(new Error('Peer localhost:2525 is not bound for account `restricted-ep`'), {
      code: 'ESOCKET',
    });
    assert.equal(resolveSendErrorCode(wrappedUnbound), 'ENDPOINT_NOT_BOUND');
    assert.equal(isRetryableSendError(wrappedUnbound, 'pre_data'), false);

    const wrappedBinding = Object.assign(
      new Error('Active binding `vb-2` for account `fault-local` does not match expected binding `vb-1`'),
      { code: 'ESOCKET' },
    );
    assert.equal(resolveSendErrorCode(wrappedBinding), 'BINDING_MISMATCH');

    const poxXml = `<Autodiscover><Response><Account><Protocol><Type>IMAP</Type><Server>imap.corp.test</Server><Port>993</Port><SSL>on</SSL></Protocol><Protocol><Type>SMTP</Type><Server>smtp.corp.test</Server><Port>587</Port><Encryption>TLS</Encryption></Protocol></Account></Response></Autodiscover>`;
    const parsedPox = parseExchangeAutodiscoverXml(poxXml);
    assert.equal(parsedPox.imap.host, 'imap.corp.test');
    assert.equal(parsedPox.smtp.starttls, true);

    let postedUrl = null;
    const discovered = await discoverMailConfig('alice@corp.test', {
      dns: { resolveMx: async () => ({ records: [] }), resolveSrv: async () => ({ records: [] }) },
      fetchFn: async (url, opts) => {
        if (opts?.method === 'POST' && url.includes('autodiscover.xml')) {
          postedUrl = url;
          return { ok: true, text: async () => poxXml };
        }
        return { ok: false, text: async () => '' };
      },
    });
    assert.equal(discovered.found, true);
    assert.equal(discovered.source, 'autodiscover');
    assert.ok(postedUrl?.endsWith('/autodiscover/autodiscover.xml'));

    // Serialized syncAccount coalescing: concurrent mail_sync waits for in-flight sync instead of skipping.
    db.upsertAccount({
      id: 'sync-race',
      email: 'race@example.test',
      vaultAccountLabel: 'race',
      vaultBindingId: 'vb-race',
      imap: { host: 'localhost', port: 993, tls: true, starttls: false },
      smtp: { host: 'localhost', port: 465, tls: true, starttls: false },
    });
    let syncConnects = 0;
    let releaseFirst;
    const firstHold = new Promise((r) => {
      releaseFirst = r;
    });
    const raceSync = new MailSyncEngine({
      db,
      tcp: null,
      events: null,
      createImapClient: () => ({
        connect: async () => {
          syncConnects += 1;
          if (syncConnects === 1) await firstHold;
        },
        list: async () => [],
        logout: async () => {},
        close: () => {},
      }),
    });
    const firstPromise = raceSync.syncAccount('sync-race');
    const secondPromise = raceSync.syncAccount('sync-race');
    releaseFirst();
    const [r1, r2] = await Promise.all([firstPromise, secondPromise]);
    assert.equal(r1.ok, true);
    assert.equal(r2.ok, true);
    assert.equal(r2.skipped, undefined);
    assert.equal(syncConnects, 2);

    // Regression: mailparser attachments without an explicit `id` bind cleanly into SQLite.
    const attFolder = db.upsertFolder({ accountId: 'sync-race', path: 'INBOX', specialUse: 'inbox', uidValidity: 1 });
    const rawWithAtt = await compileRawMime({
      from: 'sender@example.test',
      to: 'race@example.test',
      subject: 'Parsed attachment persistence',
      text: 'See attached',
      attachments: [{ filename: 'note.txt', content: Buffer.from('hello world'), contentType: 'text/plain' }],
    });
    const parsedWithAtt = await parseMimeWithMailparser(rawWithAtt);
    assert.equal(parsedWithAtt.attachments.length, 1);
    db.upsertMessage(
      {
        id: 'msg-att-bind',
        occurrenceId: 'evt1.1.attbind',
        accountId: 'sync-race',
        folderId: attFolder.id,
        uid: 7,
        threadId: 'thr-att-bind',
        subject: parsedWithAtt.subject,
        from: parsedWithAtt.from,
        to: parsedWithAtt.to,
        dateMs: parsedWithAtt.dateMs,
        snippet: parsedWithAtt.snippet,
        flags: [],
        hasAttachments: true,
      },
      { textBody: parsedWithAtt.textBody, htmlBody: parsedWithAtt.htmlBody, rawHeaders: parsedWithAtt.rawHeaders },
      parsedWithAtt.attachments,
    );
    const loadedAtt = db.getMessageAttachments('msg-att-bind');
    assert.equal(loadedAtt.length, 1);
    assert.equal(loadedAtt[0].filename, 'note.txt');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('prevents stale UID collision on move, rejects fake archive/trash folders, serializes concurrent outbox sends, guards failed SEARCH, and undoes on server', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-r2-'));
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'r2',
      email: 'r2@example.com',
      vaultAccountLabel: 'r2',
      vaultBindingId: 'vb-r2',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const inbox = db.upsertFolder({ accountId: 'r2', path: 'INBOX', specialUse: 'inbox', uidValidity: 100, uidNext: 50 });
    const trash = db.upsertFolder({ accountId: 'r2', path: 'Trash', specialUse: 'trash', uidValidity: 200, uidNext: 50 });
    const allMail = db.upsertFolder({ accountId: 'r2', path: '[Gmail]/All Mail', specialUse: 'all', uidValidity: 300, uidNext: 50 });

    const seedMsg = (id, folderId, uid, subject, flags = []) => {
      db.upsertMessage(
        {
          id,
          occurrenceId: `evt1.1.${id}`,
          accountId: 'r2',
          folderId,
          uid,
          threadId: `thr-${id}`,
          subject,
          from: { name: 'A', address: 'a@example.com' },
          to: [{ name: 'R2', address: 'r2@example.com' }],
          dateMs: Date.now(),
          snippet: subject,
          flags,
        },
        { textBody: subject },
      );
    };
    seedMsg('inbox-42', inbox.id, 42, 'Inbox 42');
    seedMsg('trash-42', trash.id, 42, 'Unrelated Trash 42');

    let sendCalls = 0;
    const outbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: () => ({
        authState: { user: 'r2@example.com', pass: 'ph' },
        transporter: {
          async sendMail(opts) {
            sendCalls += 1;
            await new Promise((r) => setTimeout(r, 35));
            return { messageId: opts.messageId, accepted: ['x@example.com'], rejected: [] };
          },
        },
      }),
    });
    const syncCalls = { moves: [], flags: [] };
    const sync = new MailSyncEngine({
      db,
      tcp: null,
      events: {},
      createImapClient: () => ({
        mailbox: { uidValidity: 100, uidNext: 50, highestModseq: '0' },
        async connect() {},
        async logout() {},
        async getMailboxLock(fp) {
          this.mailbox = { uidValidity: fp === 'INBOX' ? 100 : fp === 'Trash' ? 200 : 300, uidNext: 50 };
          return { release() {} };
        },
        async messageMove(seq, target) {
          syncCalls.moves.push({ seq, target });
          return { uidMap: new Map([[42, 901]]) };
        },
        async messageFlagsAdd(seq, flags) {
          syncCalls.flags.push({ op: 'add', seq, flags });
        },
        async messageFlagsRemove(seq, flags) {
          syncCalls.flags.push({ op: 'remove', seq, flags });
        },
        async search() {
          return false; // Simulate NO/BAD IMAP SEARCH response!
        },
        async *fetch() {},
      }),
    });
    const actions = new MailActions({
      db,
      sync,
      outbox,
      uiActions: loadUiActionsFromDisk(path.resolve(path.dirname(new URL(import.meta.url).pathname), '..')),
    });

    // P1 #5: Moving INBOX UID 42 to Trash assigns negative temp UID (no UNIQUE collision with Trash UID 42).
    const delRes = actions.mailDelete({ messageIds: ['inbox-42'] });
    const movedLocal = db.getMessageById('inbox-42');
    assert.equal(movedLocal.folder, 'Trash');
    assert.ok(movedLocal.uid < 0, `expected negative temp UID, got ${movedLocal.uid}`);
    // Permanent delete before server UID confirmation is refused (never expunges unrelated Trash UID 42!).
    assert.throws(
      () => actions.mailDeletePermanent({ messageIds: ['inbox-42'] }),
      (e) => e.code === 'PENDING_MOVE_UID_UNKNOWN',
    );
    // Flushing pending move updates row to real destination UID 901 from uidMap.
    await sync.flushPendingOps('r2');
    assert.equal(db.getMessageById('inbox-42').uid, 901);
    assert.equal(db.getMessageById('trash-42').uid, 42);

    // P2 #12: Undoing an already-flushed move enqueues inverse move using real destination UID 901!
    const undoMoved = actions.mailUndo({ undoToken: delRes.undoToken });
    assert.equal(undoMoved.undone, true);
    const pendingAfterUndo = db.listPendingOps('r2');
    assert.equal(pendingAfterUndo.length, 1);
    assert.equal(pendingAfterUndo[0].payload.sourceFolder, 'Trash');
    assert.equal(pendingAfterUndo[0].payload.targetFolder, 'INBOX');
    assert.deepEqual(pendingAfterUndo[0].payload.uids, [901]);

    // P2 #12: Undoing a flushed flag change queues inverse server flag op!
    seedMsg('flag-msg', inbox.id, 77, 'Flag Me', []);
    const flagRes = actions.mailFlag({ messageIds: ['flag-msg'], read: true });
    await sync.flushPendingOps('r2');
    const undoFlag = actions.mailUndo({ undoToken: flagRes.undoToken });
    assert.equal(undoFlag.undone, true);
    await sync.flushPendingOps('r2');
    assert.ok(
      syncCalls.flags.some((f) => f.op === 'remove' && f.seq === '77' && f.flags.includes('\\Seen')),
      'Undo of flushed flag must replay inverse flag removal on server',
    );

    // P1 #6: Archive falls back to Gmail \All when \Archive does not exist; missing folder throws FOLDER_NOT_FOUND without creating fake folder.
    seedMsg('arch-msg', inbox.id, 88, 'Archive Me');
    const archRes = actions.mailArchive({ messageIds: ['arch-msg'] });
    assert.equal(archRes.moved, 1);
    assert.equal(db.getMessageById('arch-msg').folder, '[Gmail]/All Mail');
    const folderCountBefore = db.listFolders('r2').length;
    assert.throws(
      () => actions.mailMove({ messageIds: ['flag-msg'], targetFolder: 'NonExistentFolder' }),
      (e) => e.code === 'FOLDER_NOT_FOUND',
    );
    assert.equal(db.listFolders('r2').length, folderCountBefore, 'must never invent a fake sync folder');

    // P2 #8: Failed IMAP SEARCH (`false`) must NOT wipe cached folder messages.
    const fakeClient = {
      mailbox: { uidValidity: 100, uidNext: 90, highestModseq: '0' },
      capabilities: new Set(),
      async getMailboxLock() { return { release() {} }; },
      async search() { return false; },
      async *fetch() {},
    };
    const hydratedInbox = db.listFolders('r2').find((f) => f.path === 'INBOX');
    await sync.syncFolder(db.getAccount('r2'), hydratedInbox, fakeClient);
    assert.ok(db.getMessageById('flag-msg'), 'failed SEARCH must not purge cached messages');

    // P2 #7: Concurrent reconcileOutbox calls send queued row EXACTLY ONCE!
    const snap = {
      accountId: 'r2',
      identityId: 'id-r2-default',
      vaultBindingId: 'vb-r2',
      from: 'r2@example.com',
      to: ['x@example.com'],
      cc: [],
      bcc: [],
      subject: 'Single send',
      hideUserAgent: true,
      hideTimezone: false,
      textBody: 'Once only',
      parts: [],
    };
    const digest = computeMessageDigest(snap);
    db.enqueueOutbox({
      id: 'ob-concurrent-1',
      accountId: 'r2',
      identityId: 'id-r2-default',
      vaultBindingId: 'vb-r2',
      snapshot: { ...snap, messageDigest: digest },
      messageDigest: digest,
      recipientOutcomes: { 'x@example.com': { status: 'pending' } },
      status: 'queued',
    });
    await Promise.all([
      outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true }),
      outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true }),
    ]);
    assert.equal(sendCalls, 1, 'concurrent outbox reconciles must never send twice');
    assert.equal(db.getOutboxRow('ob-concurrent-1').status, 'sent');

    // P3: Transfer-Encoding: chunked decoder.
    const chunked = Buffer.from('5\r\nHello\r\n7\r\n, world\r\n0\r\n\r\n');
    assert.equal(decodeChunkedBody(chunked).toString('utf8'), 'Hello, world');

    // R3 P2 #2: mailUndo racing an in-flight flushPendingOps move must NOT corrupt INBOX UID
    // and must defer & enqueue the real inverse server move (Trash -> INBOX) using uidMap!
    await sync.flushPendingOps('r2'); // drain earlier archive test op first
    seedMsg('race-msg-777', inbox.id, 777, 'Race Msg 777');
    let releaseMove;
    const moveStarted = new Promise((r) => {
      releaseMove = r;
    });
    let allowMoveComplete;
    const moveGate = new Promise((r) => {
      allowMoveComplete = r;
    });
    const raceMoves = [];
    const raceSync = new MailSyncEngine({
      db,
      tcp: null,
      events: {},
      createImapClient: () => ({
        mailbox: { uidValidity: 100, uidNext: 800 },
        async connect() {},
        async logout() {},
        async getMailboxLock(fp) {
          this.mailbox = { uidValidity: fp === 'INBOX' ? 100 : 200, uidNext: 800 };
          return { release() {} };
        },
        async messageMove(seq, target) {
          raceMoves.push({ seq, target });
          if (seq === '777' && target === 'Trash') {
            releaseMove();
            await moveGate;
            return { uidMap: new Map([[777, 990]]) };
          }
          return { uidMap: new Map([[990, 1077]]) };
        },
      }),
    });
    const raceMove = actions.mailMove({ messageIds: ['race-msg-777'], targetFolder: 'Trash' });
    const flushPromise = raceSync.flushPendingOps('r2');
    await moveStarted;
    // Now the move op is `running` on the server; call mailUndo mid-flight!
    const midUndo = actions.mailUndo({ undoToken: raceMove.undoToken });
    assert.equal(midUndo.undone, true);
    assert.equal(midUndo.deferred, true, 'undo during running move must defer instead of corrupting local row');
    allowMoveComplete();
    await flushPromise;
    // Deferred inverse move should now be queued from Trash (UID 990) -> INBOX!
    const pendingAfterRace = db.listPendingOps('r2');
    assert.equal(pendingAfterRace.length, 1);
    assert.equal(pendingAfterRace[0].opType, 'move');
    assert.equal(pendingAfterRace[0].payload.sourceFolder, 'Trash');
    assert.equal(pendingAfterRace[0].payload.targetFolder, 'INBOX');
    assert.deepEqual(pendingAfterRace[0].payload.uids, [990]);
    // Flush the deferred inverse move -> message returns to INBOX with its real server UID 1077!
    await raceSync.flushPendingOps('r2');
    const restoredRow = db.getMessageById('race-msg-777');
    assert.equal(restoredRow.folderId, inbox.id);
    assert.equal(restoredRow.uid, 1077, 'row must carry real INBOX UID, never Trash UID 990');

    // R3 P3: Concurrent mailSend (dispatchOutboxRow) + reconcileOutbox must stay serialized
    // so reconcileOutbox never falsely marks an active send as INTERRUPTED_UNCERTAIN.
    const obRaceId = 'ob-send-reconcile-race';
    db.enqueueOutbox({
      id: obRaceId,
      accountId: 'r2',
      identityId: 'id-r2-default',
      vaultBindingId: 'vb-r2',
      snapshot: { ...snap, messageDigest: digest },
      messageDigest: digest,
      recipientOutcomes: { 'x@example.com': { status: 'pending' } },
      status: 'queued',
    });
    const beforeSendCalls = sendCalls;
    const [sendRes, reconcileRes] = await Promise.all([
      outbox.dispatchOutboxRow(obRaceId),
      outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true }),
    ]);
    assert.equal(sendRes.status, 'sent');
    assert.equal(sendCalls - beforeSendCalls, 1, 'serialized dispatch + reconcile must send exactly once');
    assert.equal(db.getOutboxRow(obRaceId).status, 'sent');
    assert.ok(!reconcileRes.some((r) => r.outboxId === obRaceId && r.status === 'uncertain'));

    // R4 P2 #2a: Worker restart recovers interrupted `running` pending_ops back to `pending` so they replay!
    seedMsg('restart-msg-888', inbox.id, 888, 'Restart Msg 888');
    const restartMove = actions.mailMove({ messageIds: ['restart-msg-888'], targetFolder: 'Trash' });
    const restartOp = db.listPendingOpsByUndoToken(restartMove.undoToken)[0];
    assert.equal(db.claimPendingOpForRun(restartOp.id), true, 'simulate crash mid-IMAP after claiming running');
    assert.equal(db.listPendingOps('r2').length, 0, 'running op is hidden before restart recovery');
    const recovered = db.recoverInterruptedPendingOps();
    assert.equal(recovered.requeued, 1, 'startup recovery must reset running -> pending');
    assert.equal(db.listPendingOps('r2').length, 1, 'recovered op is pending again');
    await sync.flushPendingOps('r2');
    assert.equal(db.getPendingOp(restartOp.id).status, 'done');

    // R4 P2 #2b: Failed server move while `undo_requested` must cancel op and restore original (folder_id, uid)!
    seedMsg('fail-undo-999', inbox.id, 999, 'Fail Undo 999');
    let releaseFailMove;
    const failMoveStarted = new Promise((r) => {
      releaseFailMove = r;
    });
    let triggerMoveFailure;
    const failMoveGate = new Promise((r) => {
      triggerMoveFailure = r;
    });
    const failingSync = new MailSyncEngine({
      db,
      tcp: null,
      events: {},
      createImapClient: () => ({
        mailbox: { uidValidity: 100, uidNext: 1000 },
        async connect() {},
        async logout() {},
        async getMailboxLock() {
          return { release() {} };
        },
        async messageMove() {
          releaseFailMove();
          await failMoveGate;
          throw new Error('simulated network drop during MOVE');
        },
      }),
    });
    const failMove = actions.mailMove({ messageIds: ['fail-undo-999'], targetFolder: 'Trash' });
    const failFlushPromise = failingSync.flushPendingOps('r2');
    await failMoveStarted;
    const failUndo = actions.mailUndo({ undoToken: failMove.undoToken });
    assert.equal(failUndo.undone, true);
    assert.equal(failUndo.deferred, true);
    triggerMoveFailure();
    await failFlushPromise;
    const failOpAfter = db.listPendingOpsByUndoToken(failMove.undoToken)[0];
    assert.equal(failOpAfter.status, 'cancelled', 'failed server move under undo_requested must cancel cleanly');
    const restoredAfterFail = db.getMessageById('fail-undo-999');
    assert.equal(restoredAfterFail.folderId, inbox.id, 'row restored to INBOX');
    assert.equal(restoredAfterFail.uid, 999, 'row restored to original INBOX UID 999');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('R5 P1 #1: undo of a finished move never overwrites a relocated row or fires twice', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-p1-1',
      email: 'alice@example.com',
      displayName: 'Alice',
      vaultAccountLabel: 'acc-p1-1',
      vaultBindingId: 'vb-p1-1',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const inbox = db.upsertFolder({ accountId: 'acc-p1-1', path: 'INBOX', specialUse: 'inbox', uidValidity: '100', uidNext: 20 });
    const archive = db.upsertFolder({ accountId: 'acc-p1-1', path: 'Archive', specialUse: 'archive', uidValidity: '200', uidNext: 60 });
    const trash = db.upsertFolder({ accountId: 'acc-p1-1', path: 'Trash', specialUse: 'trash', uidValidity: '300', uidNext: 10 });

    const seed = (id, folderId, uid) => {
      db.upsertMessage({
        id,
        occurrenceId: `occ-${id}`,
        accountId: 'acc-p1-1',
        folderId,
        uid,
        messageId: `<${id}@example.com>`,
        threadId: `th-${id}`,
        subject: `Subject ${id}`,
        from: { name: 'Bob', address: 'bob@example.com' },
        to: [{ name: 'Alice', address: 'alice@example.com' }],
        dateMs: Date.now(),
        flags: [],
      });
    };

    const actions = new MailActions({ db, sync: null, outbox: null, uiActions: [] });
    const sync = new MailSyncEngine({
      db,
      tcp: null,
      events: {},
      createImapClient: () => ({
        mailbox: { uidValidity: 100, uidNext: 20 },
        async connect() {},
        async logout() {},
        async getMailboxLock() {
          return { release() {} };
        },
        async messageMove(seq, target) {
          const uid = Number(seq);
          const mapped = target === 'Archive' ? (uid === 10 ? 57 : 58) : 99;
          return { destination: target, uidMap: new Map([[uid, mapped]]) };
        },
      }),
    });

    // Scenario A: archive m1 (INBOX 10 -> Archive 57), then delete m1 (Archive -> Trash temp -1), then undo archive token.
    seed('m1', inbox.id, 10);
    const arch1 = actions.mailArchive({ messageIds: ['m1'] });
    await sync.flushPendingOps('acc-p1-1');
    assert.equal(db.getMessageById('m1').folderId, archive.id);
    assert.equal(db.getMessageById('m1').uid, 57);

    actions.mailDelete({ messageIds: ['m1'] });
    assert.equal(db.getMessageById('m1').folderId, trash.id);
    assert.ok(db.getMessageById('m1').uid < 0, 'm1 has temp negative UID in Trash');

    const staleUndo = actions.mailUndo({ undoToken: arch1.undoToken });
    assert.equal(staleUndo.undone, false, 'stale archive undo must not act on a message now in Trash');
    assert.equal(db.getMessageById('m1').folderId, trash.id, 'm1 must remain in Trash');
    assert.ok(db.getMessageById('m1').uid < 0, 'Trash row UID must NOT be overwritten with Archive UID 57');
    const pendingMoves = db.listPendingOps('acc-p1-1').filter((o) => o.opType === 'move');
    assert.equal(
      pendingMoves.some((o) => o.payload.sourceFolder === 'Trash' && o.payload.uids.includes(57)),
      false,
      'must never queue a MOVE of unrelated Trash UID 57',
    );

    // Scenario B: archive m2 (INBOX 11 -> Archive 58), undo once (succeeds), undo twice (must be rejected & leave INBOX temp UID intact).
    seed('m2', inbox.id, 11);
    const arch2 = actions.mailArchive({ messageIds: ['m2'] });
    await sync.flushPendingOps('acc-p1-1');
    assert.equal(db.getMessageById('m2').uid, 58);

    const firstUndo = actions.mailUndo({ undoToken: arch2.undoToken });
    assert.equal(firstUndo.undone, true);
    assert.equal(db.getMessageById('m2').folderId, inbox.id);
    assert.ok(db.getMessageById('m2').uid < 0);

    const secondUndo = actions.mailUndo({ undoToken: arch2.undoToken });
    assert.equal(secondUndo.undone, false, 'second undo of the same finished move token must be rejected');
    assert.equal(db.getMessageById('m2').folderId, inbox.id);
    assert.ok(db.getMessageById('m2').uid < 0, 'second undo must NOT stamp Archive UID 58 onto INBOX row');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('R5 P1 #2: imapflow false return fails move/flag instead of deleting row, and mailFlag never queues negative UIDs', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-p1-2',
      email: 'alice@example.com',
      displayName: 'Alice',
      vaultAccountLabel: 'acc-p1-2',
      vaultBindingId: 'vb-p1-2',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const inbox = db.upsertFolder({ accountId: 'acc-p1-2', path: 'INBOX', specialUse: 'inbox', uidValidity: '100', uidNext: 50 });
    const archive = db.upsertFolder({ accountId: 'acc-p1-2', path: 'Archive', specialUse: 'archive', uidValidity: '200', uidNext: 50 });
    db.upsertMessage({
      id: 'mv-fail',
      occurrenceId: 'occ-mv-fail',
      accountId: 'acc-p1-2',
      folderId: inbox.id,
      uid: 42,
      messageId: '<mv-fail@example.com>',
      threadId: 'th-mv-fail',
      subject: 'Move False',
      from: { name: 'Bob', address: 'bob@example.com' },
      to: [{ name: 'Alice', address: 'alice@example.com' }],
      dateMs: Date.now(),
      flags: [],
    });

    const actions = new MailActions({ db, sync: null, outbox: null, uiActions: [] });
    const moveRes = actions.mailMove({ messageIds: ['mv-fail'], targetFolder: 'Archive' });
    const moveOp = db.listPendingOpsByUndoToken(moveRes.undoToken)[0];

    const falseMoveSync = new MailSyncEngine({
      db,
      tcp: null,
      events: {},
      createImapClient: () => ({
        mailbox: { uidValidity: 100, uidNext: 50 },
        async connect() {},
        async logout() {},
        async getMailboxLock() {
          return { release() {} };
        },
        async messageMove() {
          return false; // imapflow 1.7.8 NO/BAD return value
        },
        async messageFlagsAdd() {
          return false;
        },
      }),
    });

    await falseMoveSync.flushPendingOps('acc-p1-2');
    assert.equal(db.getPendingOp(moveOp.id).status, 'pending', 'move returning false must be requeued, never marked done');
    assert.ok(db.getMessageById('mv-fail'), 'message row must NOT be deleted when IMAP MOVE returned false');

    // Now star the message while it still has temp negative UID in Archive, then replay on a working server.
    const flagCalls = [];
    const flagRes = actions.mailFlag({ messageIds: ['mv-fail'], starred: true });
    const flagOp = db.listPendingOpsByUndoToken(flagRes.undoToken)[0];
    assert.equal(
      (flagOp.payload.uids || []).some((u) => Number(u) <= 0),
      false,
      'mailFlag must never queue negative temp UIDs in payload.uids',
    );

    // First verify flag returning false also requeues cleanly when UID is positive.
    db.upsertMessage({
      id: 'flag-false',
      occurrenceId: 'occ-flag-false',
      accountId: 'acc-p1-2',
      folderId: inbox.id,
      uid: 43,
      messageId: '<flag-false@example.com>',
      threadId: 'th-flag-false',
      subject: 'Flag False',
      from: { name: 'Bob', address: 'bob@example.com' },
      to: [{ name: 'Alice', address: 'alice@example.com' }],
      dateMs: Date.now(),
      flags: [],
    });
    const flagFalseRes = actions.mailFlag({ messageIds: ['flag-false'], read: true });
    const flagFalseOp = db.listPendingOpsByUndoToken(flagFalseRes.undoToken)[0];
    await falseMoveSync.flushPendingOps('acc-p1-2');
    assert.equal(db.getPendingOp(flagFalseOp.id).status, 'pending', 'flag returning false must requeue, not mark done');

    // Now replay with working IMAP: move resolves COPYUID 91, then deferred temp-UID flag applies to real UID 91!
    const workingSync = new MailSyncEngine({
      db,
      tcp: null,
      events: {},
      createImapClient: () => ({
        mailbox: { uidValidity: 100, uidNext: 50 },
        async connect() {},
        async logout() {},
        async getMailboxLock(folder) {
          this.mailbox = { uidValidity: folder === 'Archive' ? 200 : 100, uidNext: 100 };
          return { release() {} };
        },
        async messageMove(seq, target) {
          return { destination: target, uidMap: new Map([[Number(seq), 91]]) };
        },
        async messageFlagsAdd(seq, flags) {
          flagCalls.push({ seq, flags });
          return true;
        },
        async messageFlagsRemove() {
          return true;
        },
      }),
    });
    await workingSync.flushPendingOps('acc-p1-2');
    assert.equal(db.getMessageById('mv-fail').folderId, archive.id);
    assert.equal(db.getMessageById('mv-fail').uid, 91);
    assert.ok(
      flagCalls.some((c) => c.seq === '91' && c.flags.includes('\\Flagged')),
      `expected deferred flag op to resolve real UID 91, got ${JSON.stringify(flagCalls)}`,
    );

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('R5 P2 #6: mail_received only fires for inserted rows and uses stored occurrenceId', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-p2-6',
      email: 'alice@example.com',
      displayName: 'Alice',
      vaultAccountLabel: 'acc-p2-6',
      vaultBindingId: 'vb-p2-6',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const inbox = db.upsertFolder({ accountId: 'acc-p2-6', path: 'INBOX', specialUse: 'inbox', uidValidity: '100', uidNext: 70 });
    // Pre-existing row at (INBOX, 70), simulating a message already placed back via undo COPYUID.
    db.upsertMessage({
      id: 'existing-70',
      occurrenceId: 'occ-existing-70',
      accountId: 'acc-p2-6',
      folderId: inbox.id,
      uid: 70,
      messageId: '<existing-70@example.com>',
      threadId: 'th-70',
      subject: 'Already Here',
      from: { name: 'Bob', address: 'bob@example.com' },
      to: [{ name: 'Alice', address: 'alice@example.com' }],
      dateMs: Date.now(),
      flags: [],
    });

    const emitted = [];
    const sync = new MailSyncEngine({
      db,
      tcp: null,
      events: {
        async publish(ev) {
          emitted.push(ev);
        },
        async emit() {},
      },
      createImapClient: () => ({
        mailbox: { uidValidity: 100, uidNext: 72, highestModseq: 2n },
        async connect() {},
        async logout() {},
        async list() {
          return [{ path: 'INBOX', specialUse: '\\Inbox', delimiter: '/' }];
        },
        async getMailboxLock() {
          return { release() {} };
        },
        async search() {
          return [70, 71];
        },
        async *fetch(range) {
          for (const uid of String(range).split(',').map(Number)) {
            yield {
              uid,
              flags: new Set(),
              size: 64,
              modseq: 2n,
              source: Buffer.from(`From: bob@example.com\r\nTo: alice@example.com\r\nSubject: Msg ${uid}\r\nMessage-ID: <m-${uid}@example.com>\r\n\r\nHello ${uid}`),
            };
          }
        },
      }),
    });

    await sync.syncAccount('acc-p2-6', 'INBOX');
    assert.equal(emitted.length, 1, `mail_received must fire only for newly inserted UID 71, not conflict UID 70: ${JSON.stringify(emitted)}`);
    const actions = new MailActions({ db, sync, outbox: null, uiActions: [] });
    const readRes = actions.mailRead({ occurrenceId: emitted[0].occurrenceId });
    assert.equal(readRes.messages.length, 1);
    assert.equal(readRes.messages[0].subject, 'Msg 71');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('R5 P2 #7 & #8: send_again works on uncertain outbox rows and reconcile retries retryable partial_failure rows', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-p2-7',
      email: 'alice@example.com',
      displayName: 'Alice',
      vaultAccountLabel: 'acc-p2-7',
      vaultBindingId: 'vb-p2-7',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const sentPayloads = [];
    const outbox = new MailOutboxService({
      db,
      tcp: null,
      createSmtpTransport: () => ({
        transporter: {
          async sendMail(opts) {
            sentPayloads.push(opts);
            const rcpts = opts.envelope?.to ?? opts.to;
            return { messageId: opts.messageId, accepted: rcpts, rejected: [] };
          },
          close() {},
        },
        authState: {},
      }),
    });
    const actions = new MailActions({ db, sync: null, outbox, uiActions: [] });

    // P2 #7: uncertain outbox row resolved with `send_again` must actually send.
    const uncertainRow = db.enqueueOutbox({
      id: 'ob-uncertain',
      accountId: 'acc-p2-7',
      vaultBindingId: 'vb-p2-7',
      rfc822MessageId: '<ob-uncertain@example.com>',
      messageDigest: 'sha256:uncertain',
      snapshot: {
        from: 'alice@example.com',
        to: ['bob@example.com'],
        subject: 'Uncertain retry',
        textBody: 'Body',
      },
      status: 'uncertain',
    });
    db.updateOutboxStatus(uncertainRow.id, 'uncertain', { lastErrorCode: 'AMBIGUOUS_SEND_STATE' });

    const res = await actions.mailOutboxReconcile({
      resolveOutboxId: uncertainRow.id,
      resolution: 'send_again',
    });
    assert.equal(res.resolved, true);
    assert.equal(res.sent, true, 'send_again on uncertain row must actually send');
    assert.equal(res.skippedConcurrent, undefined);
    assert.equal(db.getOutboxRow(uncertainRow.id).status, 'sent');

    // P2 #8: partial_failure row with a greylisted retryable recipient is retried automatically by reconcileOutbox.
    const partialRow = db.enqueueOutbox({
      id: 'ob-partial',
      accountId: 'acc-p2-7',
      vaultBindingId: 'vb-p2-7',
      rfc822MessageId: '<ob-partial@example.com>',
      messageDigest: 'sha256:partial',
      snapshot: {
        from: 'alice@example.com',
        to: ['ok@example.com', 'greylisted@example.com'],
        subject: 'Greylisted retry',
        textBody: 'Body',
      },
      status: 'partial_failure',
    });
    db.updateOutboxStatus(partialRow.id, 'partial_failure', {
      recipientOutcomes: {
        'ok@example.com': { status: 'accepted' },
        'greylisted@example.com': { status: 'rejected_retryable', smtpCode: 450 },
      },
      acceptedRecipients: ['ok@example.com'],
      rejectedRecipients: ['greylisted@example.com'],
      sendAfterMs: Date.now() - 1000,
    });
    await outbox.reconcileOutbox({ retryQueued: true });
    assert.equal(db.getOutboxRow(partialRow.id).status, 'sent');
    assert.deepEqual(sentPayloads.at(-1).envelope?.to, ['greylisted@example.com']);

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('R5 P2 #9 & #10: mail_label replays via IMAP with working undo, and mailRead(markRead) returns unread=false', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-p2-9',
      email: 'alice@example.com',
      displayName: 'Alice',
      vaultAccountLabel: 'acc-p2-9',
      vaultBindingId: 'vb-p2-9',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const inbox = db.upsertFolder({ accountId: 'acc-p2-9', path: 'INBOX', specialUse: 'inbox', uidValidity: '100', uidNext: 20 });
    db.upsertMessage({
      id: 'lbl-msg',
      occurrenceId: 'occ-lbl-msg',
      accountId: 'acc-p2-9',
      folderId: inbox.id,
      uid: 15,
      messageId: '<lbl-msg@example.com>',
      threadId: 'th-lbl',
      subject: 'Label + Read',
      from: { name: 'Bob', address: 'bob@example.com' },
      to: [{ name: 'Alice', address: 'alice@example.com' }],
      dateMs: Date.now(),
      flags: [],
      labels: [],
    });

    const actions = new MailActions({ db, sync: null, outbox: null, uiActions: [] });

    // P2 #10: mailRead with markRead: true must return unread: false immediately.
    const readRes = actions.mailRead({ messageId: 'lbl-msg', markRead: true });
    assert.equal(readRes.messages[0].unread, false, 'mailRead(markRead: true) must return updated unread=false');

    // P2 #9: mailLabel queues pending op, replays to IMAP, and mailUndo reverts + queues inverse IMAP removal.
    const added = [];
    const removed = [];
    const sync = new MailSyncEngine({
      db,
      tcp: null,
      events: {},
      createImapClient: () => ({
        mailbox: { uidValidity: 100, uidNext: 20 },
        capabilities: new Set(),
        async connect() {},
        async logout() {},
        async getMailboxLock() {
          return { release() {} };
        },
        async messageFlagsAdd(seq, flags) {
          added.push({ seq, flags });
          return true;
        },
        async messageFlagsRemove(seq, flags) {
          removed.push({ seq, flags });
          return true;
        },
      }),
    });

    const lblRes = actions.mailLabel({ messageIds: ['lbl-msg'], add: ['Work'] });
    const lblOps = db.listPendingOpsByUndoToken(lblRes.undoToken);
    assert.equal(lblOps.length, 1, 'mailLabel must record a pending_op with its undoToken');
    assert.equal(lblOps[0].opType, 'label');

    await sync.flushPendingOps('acc-p2-9');
    assert.ok(added.some((c) => c.seq === '15' && c.flags.includes('Work')), `expected IMAP label add, got ${JSON.stringify(added)}`);

    const undoLbl = actions.mailUndo({ undoToken: lblRes.undoToken });
    assert.equal(undoLbl.undone, true, 'mailUndo must succeed on mail_label undoToken');
    assert.deepEqual(db.getMessageById('lbl-msg').labels, []);
    await sync.flushPendingOps('acc-p2-9');
    assert.ok(removed.some((c) => c.seq === '15' && c.flags.includes('Work')), `expected IMAP label remove on undo, got ${JSON.stringify(removed)}`);

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('R6 P1 #1: flag and label replay group pendingMessageIds per folder and requeue unresolved temp UIDs', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-r6-p1',
      email: 'alice@example.com',
      displayName: 'Alice',
      vaultAccountLabel: 'acc-r6-p1',
      vaultBindingId: 'vb-r6-p1',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const inbox = db.upsertFolder({ accountId: 'acc-r6-p1', path: 'INBOX', specialUse: 'inbox', uidValidity: '100', uidNext: 30 });
    const archive = db.upsertFolder({ accountId: 'acc-r6-p1', path: 'Archive', specialUse: 'archive', uidValidity: '200', uidNext: 60 });
    const trash = db.upsertFolder({ accountId: 'acc-r6-p1', path: 'Trash', specialUse: 'trash', uidValidity: '300', uidNext: 100 });
    const validities = { INBOX: 100, Archive: 200, Trash: 300 };

    const insertMsg = (id, folderId, uid) =>
      db.upsertMessage({
        id,
        occurrenceId: `occ-${id}`,
        accountId: 'acc-r6-p1',
        folderId,
        uid,
        messageId: `<${id}@example.com>`,
        threadId: `th-${id}`,
        subject: id,
        from: { name: 'Bob', address: 'bob@example.com' },
        to: [{ name: 'Alice', address: 'alice@example.com' }],
        dateMs: Date.now(),
        flags: [],
        labels: [],
      });

    // Case A (flag): confirmed UID 10 in Archive + pendingMessageId m2 that relocated to Trash (UID 88)
    // + pendingMessageId m3 still holding temp UID -1 in Archive.
    insertMsg('m1', archive.id, 10);
    insertMsg('m2', trash.id, 88);
    insertMsg('m3', archive.id, -1);

    db.recordPendingOp({
      id: 'op-flag-mixed',
      accountId: 'acc-r6-p1',
      opType: 'flag',
      payload: {
        accountId: 'acc-r6-p1',
        sourceBindingId: 'vb-r6-p1',
        folderPath: 'Archive',
        sourceUidValidity: 200,
        uids: [10],
        pendingMessageIds: ['m2', 'm3'],
        addFlags: ['\\Flagged'],
        removeFlags: [],
      },
      inverse: { opType: 'restore_flags', items: [] },
      undoToken: 'undo-r6-1',
    });

    // Case B (label): empty uids + two pendingMessageIds in different folders (Archive UID 57, INBOX UID 25)
    insertMsg('m4', archive.id, 57);
    insertMsg('m5', inbox.id, 25);
    db.recordPendingOp({
      id: 'op-label-split',
      accountId: 'acc-r6-p1',
      opType: 'label',
      payload: {
        accountId: 'acc-r6-p1',
        sourceBindingId: 'vb-r6-p1',
        folderPath: 'Archive',
        sourceUidValidity: 200,
        uids: [],
        pendingMessageIds: ['m4', 'm5'],
        addLabels: ['Urgent'],
        removeLabels: [],
      },
      inverse: { opType: 'restore_labels', items: [] },
      undoToken: 'undo-r6-2',
    });

    const storeCalls = [];
    const sync = new MailSyncEngine({
      db,
      tcp: null,
      events: {},
      createImapClient: () => {
        let currentBox = null;
        return {
          mailbox: null,
          capabilities: new Set(),
          async connect() {},
          async logout() {},
          async getMailboxLock(path) {
            currentBox = path;
            this.mailbox = { uidValidity: validities[path] ?? 0, uidNext: 200 };
            return { release() { currentBox = null; } };
          },
          async messageFlagsAdd(seq, flags) {
            storeCalls.push({ folder: currentBox, seq, flags: [...flags] });
            return true;
          },
          async messageFlagsRemove() {
            return true;
          },
        };
      },
    });

    await sync.flushPendingOps('acc-r6-p1');

    // Flag op: Archive MUST ONLY see UID 10 (never Trash UID 88), Trash MUST ONLY see UID 88.
    const flagCalls = storeCalls.filter((c) => c.flags.includes('\\Flagged'));
    assert.deepEqual(
      flagCalls.map((c) => `${c.folder}:${c.seq}`).sort(),
      ['Archive:10', 'Trash:88'],
      `flag replay must never mix UIDs across folders: ${JSON.stringify(flagCalls)}`,
    );

    // Mixed batch with still-pending temp UID m3 MUST remain pending with ONLY m3 left (NOT done!).
    const opAfter1 = db.getPendingOp('op-flag-mixed');
    assert.equal(opAfter1.status, 'pending', 'mixed op with unresolved temp UID must stay pending');
    assert.deepEqual(opAfter1.payload.uids, [], 'already-applied confirmed UIDs must not be re-applied');
    assert.deepEqual(opAfter1.payload.pendingMessageIds, ['m3'], 'only unresolved m3 must remain queued');

    // Label op with empty uids and two different folders MUST issue one UID STORE per folder.
    const labelCalls = storeCalls.filter((c) => c.flags.includes('Urgent'));
    assert.deepEqual(
      labelCalls.map((c) => `${c.folder}:${c.seq}`).sort(),
      ['Archive:57', 'INBOX:25'],
      `label replay must run separate UID STOREs per folder: ${JSON.stringify(labelCalls)}`,
    );
    assert.equal(db.getPendingOp('op-label-split').status, 'done');

    // Now m3 gets its server UID 99 in Trash -> second flush applies ONLY Trash:99 and completes op.
    db.db.prepare('UPDATE messages SET folder_id = ?, uid = ? WHERE id = ?').run(trash.id, 99, 'm3');
    storeCalls.length = 0;
    await sync.flushPendingOps('acc-r6-p1');
    assert.deepEqual(
      storeCalls.map((c) => `${c.folder}:${c.seq}`),
      ['Trash:99'],
      `second flush must apply only newly resolved m3 in Trash: ${JSON.stringify(storeCalls)}`,
    );
    assert.equal(db.getPendingOp('op-flag-mixed').status, 'done');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('R6 P2 #4: multi-folder mailFlag and mailLabel scope inverseItems per folder for partial undo', () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-r6-p2',
      email: 'alice@example.com',
      displayName: 'Alice',
      vaultAccountLabel: 'acc-r6-p2',
      vaultBindingId: 'vb-r6-p2',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const inbox = db.upsertFolder({ accountId: 'acc-r6-p2', path: 'INBOX', specialUse: 'inbox', uidValidity: '100', uidNext: 20 });
    const archive = db.upsertFolder({ accountId: 'acc-r6-p2', path: 'Archive', specialUse: 'archive', uidValidity: '200', uidNext: 60 });

    db.upsertMessage({
      id: 'mf-inbox',
      occurrenceId: 'occ-mf-inbox',
      accountId: 'acc-r6-p2',
      folderId: inbox.id,
      uid: 10,
      messageId: '<mf-inbox@example.com>',
      threadId: 'th-mf-1',
      subject: 'Inbox msg',
      from: { name: 'Bob', address: 'bob@example.com' },
      to: [{ name: 'Alice', address: 'alice@example.com' }],
      dateMs: Date.now(),
      flags: [],
      labels: [],
    });
    db.upsertMessage({
      id: 'mf-archive',
      occurrenceId: 'occ-mf-archive',
      accountId: 'acc-r6-p2',
      folderId: archive.id,
      uid: 50,
      messageId: '<mf-archive@example.com>',
      threadId: 'th-mf-2',
      subject: 'Archive msg',
      from: { name: 'Bob', address: 'bob@example.com' },
      to: [{ name: 'Alice', address: 'alice@example.com' }],
      dateMs: Date.now(),
      flags: [],
      labels: [],
    });

    const actions = new MailActions({ db, sync: null, outbox: null, uiActions: [] });

    // Multi-folder mailFlag: INBOX op stays pending, Archive op finishes (done).
    const flagRes = actions.mailFlag({ messageIds: ['mf-inbox', 'mf-archive'], starred: true });
    const flagOps = db.listPendingOpsByUndoToken(flagRes.undoToken);
    assert.equal(flagOps.length, 2);
    const archiveFlagOp = flagOps.find((o) => o.payload.folderPath === 'Archive');
    const inboxFlagOp = flagOps.find((o) => o.payload.folderPath === 'INBOX');
    assert.deepEqual(
      inboxFlagOp.inverse.items.map((i) => i.messageId),
      ['mf-inbox'],
      'INBOX op inverse must only contain INBOX messages',
    );
    assert.deepEqual(
      archiveFlagOp.inverse.items.map((i) => i.messageId),
      ['mf-archive'],
      'Archive op inverse must only contain Archive messages',
    );
    db.markPendingOpDone(archiveFlagOp.id);

    const undoFlag = actions.mailUndo({ undoToken: flagRes.undoToken });
    assert.equal(undoFlag.undone, true);
    const pendingAfterFlagUndo = db.listPendingOps('acc-r6-p2');
    assert.ok(
      pendingAfterFlagUndo.some(
        (o) =>
          o.opType === 'flag' &&
          o.payload.folderPath === 'Archive' &&
          o.payload.uids.includes(50) &&
          o.payload.removeFlags.includes('\\Flagged'),
      ),
      `partial multi-folder flag undo must queue inverse IMAP removal for done Archive op: ${JSON.stringify(pendingAfterFlagUndo)}`,
    );
    for (const o of pendingAfterFlagUndo) db.markPendingOpDone(o.id);

    // Multi-folder mailLabel: INBOX op stays pending, Archive op finishes (done).
    const lblRes = actions.mailLabel({ messageIds: ['mf-inbox', 'mf-archive'], add: ['Work'] });
    const lblOps = db.listPendingOpsByUndoToken(lblRes.undoToken);
    assert.equal(lblOps.length, 2);
    const archiveLblOp = lblOps.find((o) => o.payload.folderPath === 'Archive');
    const inboxLblOp = lblOps.find((o) => o.payload.folderPath === 'INBOX');
    assert.deepEqual(
      inboxLblOp.inverse.items.map((i) => i.messageId),
      ['mf-inbox'],
      'INBOX label op inverse must only contain INBOX messages',
    );
    assert.deepEqual(
      archiveLblOp.inverse.items.map((i) => i.messageId),
      ['mf-archive'],
      'Archive label op inverse must only contain Archive messages',
    );
    db.markPendingOpDone(archiveLblOp.id);

    const undoLbl = actions.mailUndo({ undoToken: lblRes.undoToken });
    assert.equal(undoLbl.undone, true);
    const pendingAfterLblUndo = db.listPendingOps('acc-r6-p2');
    assert.ok(
      pendingAfterLblUndo.some(
        (o) =>
          o.opType === 'label' &&
          o.payload.folderPath === 'Archive' &&
          o.payload.uids.includes(50) &&
          o.payload.removeLabels.includes('Work'),
      ),
      `partial multi-folder label undo must queue inverse IMAP removal for done Archive op: ${JSON.stringify(pendingAfterLblUndo)}`,
    );

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('row 1354 + row 1327: normalizeAccountSlug emits kernel-valid account names, settings UI hides CLI grants, and viewAccount returns vaultAccountLabel', async () => {
    const { normalizeAccountSlug } = await import('../ui/setup-helpers.mjs');
    const kernelAccountNameRe = /^[a-z0-9-]{1,32}$/;
    for (const email of [
      'alice@gmail.com',
      'Alice.Smith_42+work@sub.example.co.uk',
      'very.long.user.name.with.dots_and_underscores@corporate-mail.example.org',
      '___@!!!',
      '',
    ]) {
      const slug = normalizeAccountSlug(email);
      assert.match(slug, kernelAccountNameRe, `slug for ${JSON.stringify(email)} must match kernel account_name(): got ${JSON.stringify(slug)}`);
    }
    const settingsUiSrc = fs.readFileSync(new URL('../ui/components/settings.mjs', import.meta.url), 'utf8');
    assert.doesNotMatch(
      settingsUiSrc,
      /CLI grant:|\/app account grant/,
      'apps/mail/ui/components/settings.mjs must not print raw CLI grant instructions in person-facing UI (row 1354)',
    );

    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-alice-example-com',
      email: 'alice@example.com',
      displayName: '',
      authKind: 'oauth2',
      vaultAccountLabel: 'alice',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const actions = new MailActions({ db, sync: {}, outbox: {}, log: { write() {} }, uiActions: [] });
    assert.deepEqual(actions.viewAccount(), { account: 'alice' });
    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('row 960: upsertFolder preserves uid_next across folder discovery and syncAccount only fetches new UIDs', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-inc',
      email: 'alice@example.com',
      displayName: 'Alice',
      authKind: 'oauth2',
      vaultAccountLabel: 'alice',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });

    const stats = { listCalls: 0, searchCalls: [], sourceFetches: [], flagFetches: 0 };
    let serverState = {
      uidNext: 3,
      exists: 2,
      highestModseq: 50n,
      messages: new Map([
        [1, 'From: bob@example.com\r\nTo: alice@example.com\r\nSubject: Msg 1\r\nMessage-ID: <m1@example.com>\r\n\r\nHello 1'],
        [2, 'From: bob@example.com\r\nTo: alice@example.com\r\nSubject: Msg 2\r\nMessage-ID: <m2@example.com>\r\n\r\nHello 2'],
      ]),
    };

    const makeMockClient = () => ({
      capabilities: new Set(['CONDSTORE']),
      mailbox: null,
      async connect() {},
      async logout() {},
      close() {},
      async list() {
        stats.listCalls += 1;
        return [{ path: 'INBOX', delimiter: '/', specialUse: '\\Inbox', flags: new Set() }];
      },
      async getMailboxLock(folderPath) {
        assert.equal(folderPath, 'INBOX');
        this.mailbox = {
          uidValidity: 100,
          uidNext: serverState.uidNext,
          exists: serverState.exists,
          highestModseq: serverState.highestModseq,
          noModseq: false,
        };
        return { release() {} };
      },
      async search(query) {
        stats.searchCalls.push(query);
        const allUids = [...serverState.messages.keys()].sort((a, b) => a - b);
        if (query.all) return allUids;
        if (query.uid) {
          const [loStr, hiStr] = String(query.uid).split(':');
          const lo = Number(loStr);
          const hi = hiStr === '*' ? Infinity : Number(hiStr);
          return allUids.filter((u) => u >= lo && u <= hi);
        }
        return [];
      },
      async *fetch(range, query) {
        if (query?.source) {
          const uids = String(range).split(',').map(Number);
          stats.sourceFetches.push(uids);
          for (const uid of uids) {
            const raw = serverState.messages.get(uid);
            if (raw) {
              yield { uid, flags: new Set(), modseq: serverState.highestModseq, size: raw.length, source: Buffer.from(raw) };
            }
          }
          return;
        }
        stats.flagFetches += 1;
      },
    });

    const engine = new MailSyncEngine({
      db,
      tcp: null,
      events: null,
      createImapClient: () => makeMockClient(),
    });

    // 1. Initial backfill caches UIDs 1 and 2 and saves uid_next = 3.
    const r1 = await engine.syncAccount('acc-inc');
    assert.equal(r1.newMessages, 2);
    assert.equal(db.getFolderByPath('acc-inc', 'INBOX').uid_next, 3);
    assert.deepEqual(stats.sourceFetches, [[1, 2]]);

    // 2. Subsequent sync with no server changes must preserve uid_next = 3 and skip redundant fetches/searches.
    stats.searchCalls.length = 0;
    stats.sourceFetches.length = 0;
    stats.flagFetches = 0;
    const r2 = await engine.syncAccount('acc-inc');
    assert.equal(r2.newMessages, 0);
    assert.equal(db.getFolderByPath('acc-inc', 'INBOX').uid_next, 3);
    assert.deepEqual(stats.sourceFetches, [], 'unchanged sync must not re-fetch cached message bodies');
    assert.equal(stats.flagFetches, 0, 'unchanged CONDSTORE highestModseq must skip flag delta fetch');
    assert.deepEqual(stats.searchCalls, [], 'unchanged exists+uidNext must skip expunge/new searches');

    // 3. One new message arrives (UID 3): incremental sync must fetch ONLY UID 3 directly without redundant SEARCHes.
    serverState.messages.set(
      3,
      'From: bob@example.com\r\nTo: alice@example.com\r\nSubject: Msg 3\r\nMessage-ID: <m3@example.com>\r\n\r\nHello 3',
    );
    serverState.uidNext = 4;
    serverState.exists = 3;
    serverState.highestModseq = 51n;
    const r3 = await engine.syncAccount('acc-inc');
    assert.equal(r3.newMessages, 1);
    assert.equal(db.getFolderByPath('acc-inc', 'INBOX').uid_next, 4);
    assert.deepEqual(stats.sourceFetches, [[3]], 'incremental sync must only fetch the newly arrived UID');
    assert.deepEqual(stats.searchCalls, [], 'single-message arrival with exact EXISTS skips redundant UID SEARCHes');

    // 4. IDLE single-folder sync for an already-known folder skips redundant IMAP LIST.
    const listBeforeIdle = stats.listCalls;
    await engine.syncAccount('acc-inc', 'INBOX');
    assert.equal(stats.listCalls, listBeforeIdle, 'single-folder sync for cached folder should skip IMAP LIST');

    // 5. Even if an older DB has uid_next reset to 1 while UIDs 1..3 are cached, sync must not re-fetch cached UIDs.
    db.updateFolderSyncCursor(db.getFolderByPath('acc-inc', 'INBOX').id, {
      uidValidity: 100,
      uidNext: 1,
      highestModseq: '51',
    });
    stats.sourceFetches.length = 0;
    await engine.syncAccount('acc-inc');
    assert.deepEqual(stats.sourceFetches, [], 'stale uid_next=1 must never re-fetch already-cached UIDs');
    assert.equal(db.getFolderByPath('acc-inc', 'INBOX').uid_next, 4);

    // 6. When server advertises LIST-STATUS + CONDSTORE: unchanged folders AND empty folders
    // whose account-wide highestModseq bumped both skip SELECT completely.
    db.upsertFolder({ accountId: 'acc-inc', path: 'Trash', specialUse: 'trash', uidValidity: 200, uidNext: 1, highestModseq: '51' });
    let selectCalls = 0;
    const statusEngine = new MailSyncEngine({
      db,
      tcp: null,
      events: null,
      createImapClient: () => ({
        capabilities: new Set(['CONDSTORE', 'LIST-STATUS']),
        mailbox: null,
        async connect() {},
        async logout() {},
        close() {},
        async list(opts) {
          assert.ok(opts?.statusQuery?.uidNext && opts?.statusQuery?.highestModseq);
          return [
            {
              path: 'INBOX',
              delimiter: '/',
              specialUse: '\\Inbox',
              flags: new Set(),
              status: {
                uidValidity: 100,
                uidNext: 4,
                messages: 3,
                highestModseq: 51n,
              },
            },
            {
              path: 'Trash',
              delimiter: '/',
              specialUse: '\\Trash',
              flags: new Set(),
              status: {
                uidValidity: 200,
                uidNext: 1,
                messages: 0,
                highestModseq: 99n,
              },
            },
          ];
        },
        async getMailboxLock() {
          selectCalls += 1;
          return { release() {} };
        },
      }),
    });
    const rStatus = await statusEngine.syncAccount('acc-inc');
    assert.equal(rStatus.ok, true);
    assert.equal(selectCalls, 0, 'unchanged and empty folders via LIST-STATUS must skip SELECT completely');
    assert.equal(db.getFolderByPath('acc-inc', 'Trash').highest_modseq, '99');

    // 7. When a slow/throttled sync exceeds syncTimeBudgetMs after syncing INBOX, secondary folders defer cleanly.
    db.upsertFolder({ accountId: 'acc-inc', path: 'Archive', specialUse: 'archive', uidValidity: 300, uidNext: 1, highestModseq: '50' });
    const selectedOrder = [];
    const budgetEngine = new MailSyncEngine({
      db,
      tcp: null,
      events: null,
      syncTimeBudgetMs: 10,
      createImapClient: () => ({
        capabilities: new Set(['CONDSTORE', 'LIST-STATUS']),
        mailbox: null,
        async connect() {},
        async logout() {},
        close() {},
        async list() {
          return [
            {
              path: 'INBOX',
              delimiter: '/',
              specialUse: '\\Inbox',
              flags: new Set(),
              status: { uidValidity: 100, uidNext: 4, messages: 3, highestModseq: 100n },
            },
            {
              path: 'Archive',
              delimiter: '/',
              specialUse: '\\Archive',
              flags: new Set(),
              status: { uidValidity: 300, uidNext: 2, messages: 1, highestModseq: 100n },
            },
            {
              path: 'Trash',
              delimiter: '/',
              specialUse: '\\Trash',
              flags: new Set(),
              status: { uidValidity: 200, uidNext: 1, messages: 0, highestModseq: 100n },
            },
          ];
        },
        async getMailboxLock(folderPath) {
          selectedOrder.push(folderPath);
          await new Promise((r) => setTimeout(r, 20));
          this.mailbox = {
            uidValidity: folderPath === 'INBOX' ? 100 : 300,
            uidNext: folderPath === 'INBOX' ? 4 : 2,
            exists: folderPath === 'INBOX' ? 3 : 0,
            highestModseq: 100n,
          };
          return { release() {} };
        },
        async search() {
          return [];
        },
        async *fetch() {},
      }),
    });
    const rBudget = await budgetEngine.syncAccount('acc-inc');
    assert.equal(rBudget.ok, true);
    assert.equal(rBudget.deferredFolders, 1);
    assert.deepEqual(selectedOrder, ['INBOX'], 'INBOX must finish first and defer remaining folders past budget');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('row 960: concurrent syncAccount calls coalesce into at most one follow-up sync', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-coal',
      email: 'alice@example.com',
      displayName: 'Alice',
      authKind: 'oauth2',
      vaultAccountLabel: 'alice',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    db.upsertFolder({ accountId: 'acc-coal', path: 'INBOX', specialUse: 'inbox', uidValidity: 10, uidNext: 5 });
    db.upsertFolder({ accountId: 'acc-coal', path: 'Sent', specialUse: 'sent', uidValidity: 20, uidNext: 5 });

    let releaseFirst;
    const firstBlocked = new Promise((resolve) => {
      releaseFirst = resolve;
    });
    let firstEntered;
    const firstEnteredPromise = new Promise((resolve) => {
      firstEntered = resolve;
    });
    let runs = 0;
    const syncedFoldersPerRun = [];

    const engine = new MailSyncEngine({
      db,
      tcp: null,
      events: null,
      createImapClient: () => {
        const runIdx = ++runs;
        const folders = [];
        syncedFoldersPerRun.push(folders);
        return {
          capabilities: new Set(),
          mailbox: null,
          async connect() {
            if (runIdx === 1) {
              firstEntered();
              await firstBlocked;
            }
          },
          async logout() {},
          close() {},
          async list() {
            return [
              { path: 'INBOX', delimiter: '/', specialUse: '\\Inbox', flags: new Set() },
              { path: 'Sent', delimiter: '/', specialUse: '\\Sent', flags: new Set() },
            ];
          },
          async getMailboxLock(folderPath) {
            folders.push(folderPath);
            this.mailbox = { uidValidity: folderPath === 'INBOX' ? 10 : 20, uidNext: 5, exists: 0, highestModseq: 0n };
            return { release() {} };
          },
          async search() {
            return [];
          },
          async *fetch() {},
        };
      },
    });

    const p1 = engine.syncAccount('acc-coal', 'INBOX');
    await firstEnteredPromise;

    // Five overlapping sync requests (mixing single-folder and full sync) must coalesce into ONE full follow-up.
    const waiters = [
      engine.syncAccount('acc-coal', 'INBOX'),
      engine.syncAccount('acc-coal', 'INBOX'),
      engine.syncAccount('acc-coal', null),
      engine.syncAccount('acc-coal', 'Sent'),
      engine.syncAccount('acc-coal', 'INBOX'),
    ];
    releaseFirst();

    const results = await Promise.all([p1, ...waiters]);
    assert.equal(runs, 2, `expected 1 active + 1 coalesced follow-up sync, got ${runs}`);
    assert.deepEqual(syncedFoldersPerRun[0], ['INBOX']);
    assert.deepEqual(syncedFoldersPerRun[1], ['INBOX', 'Sent'], 'mixed waiters must widen follow-up to full sync');
    for (const res of results) {
      assert.equal(res.ok, true);
    }

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('row 960: reuses warm sync IMAP client, retries once on stale connection, and evicts on rebind', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-reuse',
      email: 'alice@example.com',
      displayName: 'Alice',
      authKind: 'oauth2',
      vaultAccountLabel: 'alice',
      vaultBindingId: 'bind-1',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    db.upsertFolder({ accountId: 'acc-reuse', path: 'INBOX', specialUse: 'inbox', uidValidity: 10, uidNext: 5, highestModseq: '9' });

    let connects = 0;
    let listCalls = 0;
    let failNextList = false;
    const closedClients = [];

    const engine = new MailSyncEngine({
      db,
      tcp: null,
      events: null,
      createImapClient: (_acc, opts) => {
        const id = connects + 1;
        assert.equal(opts.disableAutoIdle, true);
        return {
          id,
          usable: false,
          capabilities: new Set(['CONDSTORE', 'LIST-STATUS']),
          mailbox: null,
          async connect() {
            connects += 1;
            this.usable = true;
          },
          async logout() {
            this.usable = false;
            closedClients.push(id);
          },
          close() {
            this.usable = false;
            closedClients.push(id);
          },
          async list() {
            listCalls += 1;
            if (failNextList) {
              failNextList = false;
              throw new Error('ECONNRESET');
            }
            return [
              {
                path: 'INBOX',
                delimiter: '/',
                specialUse: '\\Inbox',
                flags: new Set(),
                status: { uidValidity: 10, uidNext: 5, messages: 0, highestModseq: 9n },
              },
            ];
          },
          async getMailboxLock() {
            this.mailbox = { uidValidity: 10, uidNext: 5, exists: 0, highestModseq: 9n };
            return { release() {} };
          },
          async search() {
            return [];
          },
          async *fetch() {},
        };
      },
    });

    // Two consecutive syncs reuse the single warm IMAP connection.
    await engine.syncAccount('acc-reuse');
    await engine.syncAccount('acc-reuse');
    assert.equal(connects, 1, 'second sync must reuse the warm IMAP connection');
    assert.equal(listCalls, 2);

    // If the reused connection fails mid-sync, it is evicted and retried once on a fresh connection.
    failNextList = true;
    const retryRes = await engine.syncAccount('acc-reuse');
    assert.equal(retryRes.ok, true);
    assert.equal(connects, 2, 'stale connection error must trigger one reconnect retry');
    assert.ok(closedClients.includes(1), 'stale connection must be closed');

    // Rebinding the account must evict the old connection and connect a new binding-pinned client.
    db.upsertAccount({
      id: 'acc-reuse',
      email: 'alice@example.com',
      displayName: 'Alice',
      authKind: 'oauth2',
      vaultAccountLabel: 'alice',
      vaultBindingId: 'bind-2',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    await engine.syncAccount('acc-reuse');
    assert.equal(connects, 3, 'rebound account must open a fresh binding-pinned IMAP client');
    assert.ok(closedClients.includes(2), 'previous binding client must be closed on rebind');

    engine.stopAllIdle();
    assert.ok(closedClients.includes(3), 'shutdown must close parked sync clients');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('row 960: coalesced follow-up sync and mail_received emission detach from an earlier caller AsyncLocalStorage scope', async () => {
    const { AsyncLocalStorage } = await import('node:async_hooks');
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-als',
      email: 'alice@example.com',
      displayName: 'Alice',
      authKind: 'oauth2',
      vaultAccountLabel: 'alice',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    db.upsertFolder({ accountId: 'acc-als', path: 'INBOX', specialUse: 'inbox', uidValidity: 10, uidNext: 2, highestModseq: '5' });

    const callerScope = new AsyncLocalStorage();
    let releaseFirst;
    const firstBlocked = new Promise((r) => {
      releaseFirst = r;
    });
    let firstEntered;
    const firstEnteredP = new Promise((r) => {
      firstEntered = r;
    });
    let runCount = 0;
    const observedScopes = { followUpRun: 'unset', publish: 'unset' };

    const engine = new MailSyncEngine({
      db,
      tcp: null,
      events: {
        async publish() {
          observedScopes.publish = callerScope.getStore();
          return { published: true };
        },
        async automations() {
          return [];
        },
        async emit() {
          return { receiptId: 'r1', state: 'queued' };
        },
      },
      createImapClient: () => {
        const idx = ++runCount;
        return {
          capabilities: new Set(),
          mailbox: null,
          async connect() {
            if (idx === 1) {
              firstEntered();
              await firstBlocked;
            } else {
              observedScopes.followUpRun = callerScope.getStore();
            }
          },
          async logout() {},
          close() {},
          async list() {
            return [{ path: 'INBOX', delimiter: '/', specialUse: '\\Inbox', flags: new Set() }];
          },
          async getMailboxLock() {
            this.mailbox = { uidValidity: 10, uidNext: idx === 1 ? 2 : 3, exists: idx === 1 ? 0 : 1, highestModseq: 6n };
            return { release() {} };
          },
          async search() {
            return idx === 1 ? [] : [2];
          },
          async *fetch(range, query) {
            if (idx === 2 && query?.source) {
              yield {
                uid: 2,
                flags: new Set(),
                modseq: 6n,
                size: 80,
                source: Buffer.from(
                  'From: bob@example.com\r\nTo: alice@example.com\r\nSubject: Detached\r\nMessage-ID: <det@example.com>\r\n\r\nHi',
                ),
              };
            }
          },
        };
      },
    });

    const p1 = callerScope.run({ aborted: true, call: 'caller-1' }, () => engine.syncAccount('acc-als', 'INBOX'));
    await firstEnteredP;
    const p2 = callerScope.run({ aborted: false, call: 'caller-2' }, () => engine.syncAccount('acc-als', 'INBOX'));
    releaseFirst();
    await Promise.all([p1, p2]);

    assert.equal(observedScopes.followUpRun, undefined, 'coalesced follow-up sync must not inherit caller-1 AsyncLocalStorage');
    assert.equal(observedScopes.publish, undefined, 'mail_received emission must not inherit an expired/aborted caller AsyncLocalStorage');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('row 960 P2: refreshes already-selected mailbox metadata when reusing a parked sync client', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-sel',
      email: 'alice@example.com',
      displayName: 'Alice',
      authKind: 'oauth2',
      vaultAccountLabel: 'alice',
      vaultBindingId: 'bind-sel-1',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    db.upsertFolder({ accountId: 'acc-sel', path: 'INBOX', specialUse: 'inbox', uidValidity: 10, uidNext: 2, highestModseq: '5' });

    const serverMessages = new Map([
      [1, 'From: bob@example.com\r\nTo: alice@example.com\r\nSubject: Existing\r\nMessage-ID: <sel1@example.com>\r\n\r\nOld'],
    ]);
    let serverUidNext = 2;
    let serverModseq = 5n;
    let connects = 0;
    let mailboxOpens = 0;

    // Mirrors ImapFlow 1.7.8: getMailboxLock() fast-paths an already-selected mailbox without
    // issuing SELECT, leaving client.mailbox.{uidNext,exists,highestModseq} stale until mailboxOpen().
    const engine = new MailSyncEngine({
      db,
      tcp: null,
      events: null,
      createImapClient: () => ({
        usable: false,
        capabilities: new Set(['CONDSTORE']),
        mailbox: null,
        async connect() {
          connects += 1;
          this.usable = true;
        },
        async logout() {
          this.usable = false;
        },
        close() {
          this.usable = false;
        },
        async mailboxOpen(folderPath) {
          mailboxOpens += 1;
          this.mailbox = {
            path: folderPath,
            uidValidity: 10,
            uidNext: serverUidNext,
            exists: serverMessages.size,
            highestModseq: serverModseq,
            noModseq: false,
          };
          return this.mailbox;
        },
        async getMailboxLock(folderPath) {
          if (!this.mailbox || this.mailbox.path !== folderPath) {
            await this.mailboxOpen(folderPath);
          }
          return { release() {} };
        },
        async search() {
          return [...serverMessages.keys()];
        },
        async *fetch(range, query) {
          if (!query?.source) return;
          for (const uid of String(range).split(',').map(Number)) {
            const raw = serverMessages.get(uid);
            if (raw) {
              yield { uid, flags: new Set(), modseq: serverModseq, size: raw.length, source: Buffer.from(raw) };
            }
          }
        },
      }),
    });

    // 1. First targeted INBOX sync selects INBOX and parks the usable client with INBOX selected.
    const r1 = await engine.syncAccount('acc-sel', 'INBOX');
    assert.equal(r1.ok, true);
    assert.equal(connects, 1);
    assert.equal(mailboxOpens, 1);

    // 2. A new email arrives while the sync client is parked on INBOX.
    serverMessages.set(
      2,
      'From: bob@example.com\r\nTo: alice@example.com\r\nSubject: Arrived while parked\r\nMessage-ID: <sel2@example.com>\r\n\r\nFresh',
    );
    serverUidNext = 3;
    serverModseq = 6n;

    // 3. Second targeted INBOX sync reuses the parked client and MUST refresh mailbox metadata and fetch UID 2.
    const r2 = await engine.syncAccount('acc-sel', 'INBOX');
    assert.equal(connects, 1, 'second sync must reuse the parked sync client');
    assert.equal(mailboxOpens, 2, 'reused client with INBOX already selected must re-SELECT via mailboxOpen');
    assert.equal(r2.newMessages, 1, 'newly arrived message must be fetched instead of skipped by stale uidNext');
    assert.equal(db.getFolderByPath('acc-sel', 'INBOX').uid_next, 3);

    engine.stopAllIdle();
    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('row 962: syncAccount reuses its IMAP client for flushPendingOps and enforces syncTimeBudgetMs across pending ops', async () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-962-ops',
      email: 'ops@example.com',
      displayName: 'Ops',
      authKind: 'oauth2',
      vaultAccountLabel: 'ops',
      vaultBindingId: 'vb-1',
      imap: { host: 'imap.example.com', port: 993, tls: true },
      smtp: { host: 'smtp.example.com', port: 465, tls: true },
    });
    const inbox = db.upsertFolder({
      accountId: 'acc-962-ops',
      path: 'INBOX',
      specialUse: 'inbox',
      uidValidity: 10,
      uidNext: 5,
    });
    db.updateFolderSyncCursor(inbox.id, { uidValidity: 10, uidNext: 5, highestModseq: '50' });
    for (const uid of [1, 2, 3, 4]) {
      db.upsertMessage(
        {
          id: `msg-962-${uid}`,
          occurrenceId: `evt.962.${uid}`,
          accountId: 'acc-962-ops',
          folderId: inbox.id,
          uid,
          threadId: `thr-962-${uid}`,
          subject: `Msg ${uid}`,
          from: { name: 'A', address: 'a@example.com' },
          to: [{ name: '', address: 'ops@example.com' }],
          dateMs: Date.now() + uid,
          snippet: 's',
          flags: [],
        },
        { textBody: 'body', htmlBody: '', rawHeaders: '' },
        [],
      );
    }
    const actions = new MailActions({ db, sync: { syncAccount: async () => ({}) }, outbox: {} });
    actions.mailFlag({ messageIds: ['msg-962-1'], read: true });
    actions.mailFlag({ messageIds: ['msg-962-2'], starred: true });
    actions.mailFlag({ messageIds: ['msg-962-3'], read: true });

    let createdClients = 0;
    const flagAdds = [];
    const engine = new MailSyncEngine({
      db,
      tcp: null,
      syncTimeBudgetMs: 18_000,
      createImapClient: (_acc, opts) => {
        createdClients += 1;
        assert.equal(opts?.disableAutoIdle, true, 'sync and pending-op clients must disable auto-IDLE');
        return {
          usable: true,
          capabilities: new Set(['LIST-STATUS', 'CONDSTORE']),
          mailbox: null,
          async connect() {},
          async logout() {},
          close() {},
          async list() {
            return [{
              path: 'INBOX',
              delimiter: '/',
              specialUse: '\\Inbox',
              flags: new Set(),
              status: { messages: 4, uidValidity: 10, uidNext: 5, highestModseq: 50n },
            }];
          },
          async getMailboxLock() {
            this.mailbox = { path: 'INBOX', uidValidity: 10, uidNext: 5, exists: 4, highestModseq: 50n };
            return { release() {} };
          },
          async messageFlagsAdd(seq, flags) {
            flagAdds.push({ seq, flags });
            return true;
          },
          async messageFlagsRemove() { return true; },
          async search() { return [1, 2, 3, 4]; },
          async *fetch() {},
        };
      },
    });

    const res = await engine.syncAccount('acc-962-ops');
    assert.equal(res.ok, true);
    assert.equal(createdClients, 1, 'flushPendingOps must reuse the active sync IMAP client instead of opening a new connection per op');
    assert.equal(flagAdds.length, 3, 'all 3 queued flag ops must execute');
    assert.equal(db.listPendingOps('acc-962-ops').length, 0);

    // Budget test: 3 slow ops under a tight 40ms budget must defer remaining ops cleanly instead of hanging past RPC deadline
    actions.mailFlag({ messageIds: ['msg-962-1'], read: false });
    actions.mailFlag({ messageIds: ['msg-962-2'], starred: false });
    actions.mailFlag({ messageIds: ['msg-962-3'], read: false });
    const budgeted = new MailSyncEngine({
      db,
      tcp: null,
      syncTimeBudgetMs: 40,
      createImapClient: () => ({
        usable: true,
        capabilities: new Set(['LIST-STATUS', 'CONDSTORE']),
        mailbox: null,
        async connect() {},
        async logout() {},
        close() {},
        async list() { return []; },
        async getMailboxLock() {
          this.mailbox = { path: 'INBOX', uidValidity: 10, uidNext: 5, exists: 4, highestModseq: 50n };
          return { release() {} };
        },
        async messageFlagsRemove() {
          await new Promise((r) => setTimeout(r, 50));
          return true;
        },
      }),
    });
    const budgetRes = await budgeted.syncAccount('acc-962-ops');
    assert.equal(budgetRes.ok, true);
    assert.ok(budgetRes.deferredOps > 0, `expected deferredOps > 0 when ops exceed syncTimeBudgetMs, got ${JSON.stringify(budgetRes)}`);
    assert.ok(db.listPendingOps('acc-962-ops').length > 0, 'deferred ops must remain pending for the next sync');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('row 962: mail_read(threadId) deduplicates multi-folder Gmail copies and preserves empty recipient display names', () => {
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-962-dedupe',
      email: 'me@gmail.com',
      displayName: 'Me',
      authKind: 'oauth2',
      vaultAccountLabel: 'me',
      vaultBindingId: 'vb-1',
      imap: { host: 'imap.gmail.com', port: 993, tls: true },
      smtp: { host: 'smtp.gmail.com', port: 465, tls: true },
    });
    const inbox = db.upsertFolder({ accountId: 'acc-962-dedupe', path: 'INBOX', specialUse: 'inbox', uidValidity: 1 });
    const sent = db.upsertFolder({ accountId: 'acc-962-dedupe', path: '[Gmail]/Sent Mail', specialUse: 'sent', uidValidity: 5 });
    const allMail = db.upsertFolder({ accountId: 'acc-962-dedupe', path: '[Gmail]/All Mail', specialUse: 'all', uidValidity: 12 });

    for (const [suffix, folder] of [['all', allMail], ['sent', sent], ['inbox', inbox]]) {
      db.upsertMessage(
        {
          id: `msg-dup-${suffix}`,
          occurrenceId: `evt.dup.${suffix}`,
          accountId: 'acc-962-dedupe',
          folderId: folder.id,
          uid: 10,
          messageId: '<same-rfc-id@gmail.com>',
          threadId: 'thr-dup-1',
          subject: 'Hello self',
          from: { name: 'Me', address: 'me@gmail.com' },
          to: [{ name: '', address: 'me@gmail.com' }],
          dateMs: 1700000000000,
          snippet: 'hi',
          flags: [],
        },
        { textBody: 'Hello self body', htmlBody: '', rawHeaders: '' },
        [],
      );
    }

    const actions = new MailActions({ db, sync: {}, outbox: {} });
    const rd = actions.mailRead({ threadId: 'thr-dup-1' });
    assert.equal(rd.messages.length, 1, 'multi-folder copies with identical message_id must deduplicate to 1 message in thread read');
    assert.equal(rd.messages[0].folder, 'INBOX', 'deduplication must prefer INBOX over Sent Mail and All Mail');
    assert.equal(rd.messages[0].to[0].name, '', 'empty recipient display name must remain empty string, not "-"');
    assert.equal(rd.messages[0].to[0].address, 'me@gmail.com');

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('row 962: repeated full syncs without LIST-STATUS resume deferred folders instead of starving later folders', async (ctx) => {
    // The test's own clock: only the server's answers take time, so a busy machine changes nothing.
    let now = Date.now();
    ctx.mock.method(Date, 'now', () => now);
    const take = (ms) => {
      if (slowMode) now += ms;
    };
    const dir = makeTempDir();
    const db = new MailDatabase(dir);
    db.upsertAccount({
      id: 'acc-962-rotate',
      email: 'me@example.test',
      displayName: 'Me',
      authKind: 'password',
      vaultAccountLabel: 'me',
      vaultBindingId: 'vb-rot',
      imap: { host: 'imap.example.test', port: 993, tls: true },
      smtp: { host: 'smtp.example.test', port: 465, tls: true },
    });

    const syncedOrder = [];
    let slowMode = true;
    const engine = new MailSyncEngine({
      db,
      tcp: null,
      syncTimeBudgetMs: 30,
      createImapClient: () => ({
        usable: true,
        // No LIST-STATUS and no CONDSTORE: every folder stays in changedFolders on every full sync.
        capabilities: new Set(),
        mailbox: null,
        async connect() {
          take(15);
        },
        async logout() {},
        close() {},
        async list() {
          take(20);
          return [
            { path: 'INBOX', delimiter: '/', specialUse: '\\Inbox', flags: new Set() },
            { path: 'Sent', delimiter: '/', specialUse: '\\Sent', flags: new Set() },
            { path: 'Archive', delimiter: '/', specialUse: '\\Archive', flags: new Set() },
          ];
        },
        async getMailboxLock(folderPath) {
          take(25);
          this.mailbox = { path: folderPath, uidValidity: 10, uidNext: 2, exists: 0, noModseq: true };
          syncedOrder.push(folderPath);
          return { release() {} };
        },
        async mailboxOpen(folderPath) {
          this.mailbox = { path: folderPath, uidValidity: 10, uidNext: 2, exists: 0, noModseq: true };
        },
        async search() {
          return [];
        },
        async *fetch() {},
      }),
    });

    // Pass 1 (cold start): connect + list exceeds 30ms -> defers all 3 folders and parks the client.
    const p1 = await engine.syncAccount('acc-962-rotate');
    assert.equal(p1.ok, true);
    assert.equal(p1.deferredFolders, 3);
    assert.deepEqual(syncedOrder, []);

    // Passes 2-4 (each exhausts budget after 1 folder): must rotate through all folders (INBOX -> Archive -> Sent).
    const p2 = await engine.syncAccount('acc-962-rotate');
    assert.equal(p2.ok, true);
    assert.equal(p2.deferredFolders, 2);

    const p3 = await engine.syncAccount('acc-962-rotate');
    assert.equal(p3.ok, true);
    assert.equal(p3.deferredFolders, 2);

    const p4 = await engine.syncAccount('acc-962-rotate');
    assert.equal(p4.ok, true);
    assert.equal(p4.deferredFolders, 2);

    assert.deepEqual(
      syncedOrder,
      ['INBOX', 'Archive', 'Sent'],
      'deferred folders must resume ahead of already-synced folders on subsequent passes',
    );

    // Every folder received its initial cursor backfill instead of being starved.
    for (const folder of db.listFolders('acc-962-rotate')) {
      assert.equal(folder.uidValidity, 10, `folder ${folder.path} must have been backfilled`);
    }

    // Pass 5 (fast server): completes all remaining folders and clears continuation so pass 6 starts at INBOX.
    slowMode = false;
    syncedOrder.length = 0;
    const p5 = await engine.syncAccount('acc-962-rotate');
    assert.equal(p5.ok, true);
    assert.equal(p5.deferredFolders, undefined);
    assert.deepEqual(syncedOrder, ['INBOX', 'Archive', 'Sent']);

    engine.closeAllSyncClients();
    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('Row 1225: fits over-limit multi-line Mail subjects to notification title limits and isolates raise errors from event fanout', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-r1225-'));
    const db = new MailDatabase(dir);
    const acc = db.upsertAccount({
      id: 'acc-r1225',
      email: 'owner@example.test',
      displayName: 'Owner',
      authKind: 'password',
      vaultAccountLabel: 'owner',
      vaultBindingId: 'vb-r1225',
      imap: { host: 'imap.example.test', port: 993, tls: true },
      smtp: { host: 'smtp.example.test', port: 465, tls: true },
    });
    db.upsertFolder({
      accountId: acc.id,
      path: 'INBOX',
      specialUse: 'inbox',
      uidValidity: '42',
      uidNext: 2,
      notifyEnabled: true,
    });

    const raised = [];
    const published = [];
    const emitted = [];
    let shouldThrow = false;
    const longSubject = `Quarterly\nReview\r\n${'Äöü-🚀-'.repeat(40)}end`;
    const makeRaw = (uid, subject) =>
      Buffer.from(
        `From: "Alice Example" <alice@example.test>\r\nTo: owner@example.test\r\nSubject: =?UTF-8?B?${Buffer.from(subject, 'utf8').toString('base64')}?=\r\nMessage-ID: <m-${uid}@example.test>\r\nDate: Wed, 16 Dec 2026 12:00:00 +0000\r\n\r\nHello body ${uid}\r\n`,
        'utf8',
      );

    let batch = [{ uid: 2, subject: longSubject }];
    let serverUidNext = 10;
    const engine = new MailSyncEngine({
      db,
      notifications: {
        async raise(payload) {
          if (shouldThrow) throw new Error('simulated notification failure');
          raised.push(payload);
          return { cardId: `app:${payload.itemId}` };
        },
      },
      events: {
        async publish(ev) {
          published.push(ev);
        },
        async automations() {
          return [{ automationId: 'auto-1', eventName: 'mail_received', status: 'active' }];
        },
        async emit(ev) {
          emitted.push(ev);
        },
      },
      createImapClient: () => ({
        async connect() {},
        async logout() {},
        async list() {
          return [{ path: 'INBOX', specialUse: '\\Inbox', flags: new Set() }];
        },
        async getMailboxLock() {
          this.mailbox = { path: 'INBOX', uidValidity: 42, uidNext: serverUidNext, exists: batch.length, noModseq: true };
          return { release() {} };
        },
        async search() {
          return batch.map((m) => m.uid);
        },
        async *fetch() {
          for (const item of batch) {
            yield {
              uid: item.uid,
              flags: new Set(),
              envelope: { messageId: `<m-${item.uid}@example.test>`, subject: item.subject },
              source: makeRaw(item.uid, item.subject),
            };
          }
        },
      }),
    });

    const first = await engine.syncAccount(acc.id);
    assert.equal(first.ok, true);
    assert.equal(raised.length, 1);
    assert.ok(!/[\r\n]/.test(raised[0].title), 'notification title must be a single line');
    assert.ok(Buffer.byteLength(raised[0].title, 'utf8') <= 256, 'notification title must fit 256 UTF-8 bytes');
    assert.equal(published.length, 1, 'events.publish must run alongside notification');
    assert.equal(emitted.length, 1, 'events.emit must run alongside notification');

    // Even when notifications.raise throws, existing events.publish + events.emit must still execute!
    shouldThrow = true;
    batch = [{ uid: 3, subject: 'Follow-up after raise error' }];
    serverUidNext = 11;
    const second = await engine.syncAccount(acc.id);
    assert.equal(second.ok, true);
    assert.equal(published.length, 2, 'events.publish must still run when notifications.raise fails');
    assert.equal(emitted.length, 2, 'events.emit must still run when notifications.raise fails');

    engine.closeAllSyncClients();
    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it('viewChanges marks dropped=true when client revision is ahead of restarted worker changeSeq', () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'mail-view-changes-'));
    const db = new MailDatabase(dir);
    const actions = new MailActions({ db, sync: null, outbox: null, dns: null, fetchFn: null, log: null });

    const res = actions.viewChanges({ since: 5 });
    assert.equal(res.latest, 0);
    assert.equal(res.dropped, true);
    assert.deepEqual(res.changes, []);

    db.close();
    fs.rmSync(dir, { recursive: true, force: true });
  });
});
