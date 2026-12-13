import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import {
  MAX_ATTACHMENT_CHUNK_BYTES,
  buildFolderTree,
  buildOutboxReconcileInput,
  buildReaderIframeSpec,
  buildSafeHtmlCsp,
  chunkBytesForStaging,
  composeBodyWithSignatureAndQuote,
  createRemoteImagePolicy,
  extractLinksFromHtml,
  getOutboxActionsForRow,
  isDeceptiveLink,
  parseAuthResultsSummary,
  parseSearchQuery,
  resolveKeyboardShortcut,
  stageAttachmentChunks,
  summarizeOutboxCounts,
  validateMailPort,
} from '../ui/components/utils.mjs';
import { groupMessagesByThread, sortMessageItems } from '../ui/components/message-list.mjs';
import { MailDatabase } from '../runtime/db.mjs';
import { MailActions, loadUiActionsFromDisk } from '../runtime/actions.mjs';
import { MailOutboxService } from '../runtime/outbox.mjs';

describe('HTML iframe sandbox & strict CSP generation', () => {
  it('generates strict default CSP blocking remote images and empty sandbox attribute', () => {
    const html = '<p>Hello</p><script>alert(1)</script><img src="https://tracker.test/pixel.png" onerror="evil()" /><a href="javascript:alert(2)">click</a>';
    const spec = buildReaderIframeSpec(html, { allowRemoteImages: false, readerTheme: 'dark' });

    assert.equal(spec.sandbox, '');
    assert.equal(spec.referrerPolicy, 'no-referrer');
    assert.equal(
      spec.csp,
      "default-src 'none'; style-src data:; img-src data: cid:; font-src data:;",
    );
    assert.equal(spec.blockedCount, 1);
    assert.ok(spec.srcdoc.includes('http-equiv="Content-Security-Policy"'));
    assert.ok(!spec.srcdoc.includes('<script>'));
    assert.ok(!spec.srcdoc.includes('onerror='));
    assert.ok(!spec.srcdoc.includes('javascript:alert'));
    assert.ok(spec.srcdoc.includes('data-blocked-src="https://tracker.test/pixel.png"'));
    assert.ok(!/\ssrc="https:\/\/tracker\.test\/pixel\.png"/.test(spec.srcdoc));
    // Re-sanitizing already-blocked HTML must stay idempotent (never double-prefix)
    const again = buildReaderIframeSpec(spec.srcdoc, { allowRemoteImages: false });
    assert.ok(!again.srcdoc.includes('data-blocked-data-blocked-src'));
  });

  it('restores blocked remote image URLs and widens img-src only when explicitly allowed', () => {
    const preSanitized = '<p>Newsletter</p><img data-blocked-src="https://cdn.example.com/hero.jpg" alt="hero">';
    const blockedSpec = buildReaderIframeSpec(preSanitized, { allowRemoteImages: false });
    assert.equal(blockedSpec.blockedCount, 1);
    assert.ok(blockedSpec.csp.includes('img-src data: cid:;'));

    const allowedSpec = buildReaderIframeSpec(preSanitized, { allowRemoteImages: true });
    assert.equal(allowedSpec.blockedCount, 0);
    assert.equal(
      buildSafeHtmlCsp({ allowRemoteImages: true }),
      "default-src 'none'; style-src data:; img-src data: cid: https: http:; font-src data:;",
    );
    assert.ok(allowedSpec.srcdoc.includes('src="https://cdn.example.com/hero.jpg"'));
  });

  it('row 1051: keeps Mail markup and HTML email frames free of inline styles under style-src data: blob:', () => {
    const indexHtml = fs.readFileSync(new URL('../ui/index.html', import.meta.url), 'utf8');
    assert.ok(
      !/\sstyle\s*=/i.test(indexHtml),
      'apps/mail/ui/index.html must not contain inline style attributes blocked by the trusted App host CSP',
    );
    assert.ok(
      !/<style\b/i.test(indexHtml),
      'apps/mail/ui/index.html must not contain inline <style> blocks',
    );

    const styledEmail = [
      '<link rel="stylesheet" href="https://evil.test/steal.css">',
      '<base href="https://evil.test/">',
      '<style>@import url("https://evil.test/x.css"); .card { color: #123456; background-image: url("https://tracker.test/bg.png"); }</style>',
      '<p class="card" style="color: rgb(1, 2, 3); font-weight: 700">Hello</p>',
      '<div style="padding: 4px} body { display: none">Guarded</div>',
    ].join('');
    const spec = buildReaderIframeSpec(styledEmail, { allowRemoteImages: false, readerTheme: 'light' });

    assert.ok(!/<style\b/i.test(spec.srcdoc), 'reader iframe must not emit inline <style> tags');
    assert.ok(!/\sstyle\s*=/i.test(spec.srcdoc), 'reader iframe must not leave inline style= attributes');
    assert.ok(!/evil\.test/i.test(spec.srcdoc), 'untrusted <link>/<base>/@import must be stripped');
    const linkMatch = spec.srcdoc.match(/<link rel="stylesheet" href="data:text\/css;base64,([^"]+)">/);
    assert.ok(linkMatch, 'reader iframe must load its stylesheet via a data:text/css;base64 link');
    const decodedCss = Buffer.from(linkMatch[1], 'base64').toString('utf8');
    assert.ok(decodedCss.includes('.card { color: #123456;'), 'email <style> rules are lifted into the data: stylesheet');
    assert.ok(!decodedCss.includes('@import'), '@import rules must be stripped from lifted email CSS');
    assert.ok(!decodedCss.includes('tracker.test/bg.png'), 'remote CSS url() must be stripped when remote images are blocked');
    assert.ok(decodedCss.includes('color: rgb(1, 2, 3); font-weight: 700'), 'inline style attributes are lifted to CSS classes');
    assert.ok(!decodedCss.includes('body { display: none'), 'inline style values must not break out of their rule block');
    assert.match(spec.srcdoc, /<p class="card cx-s-\d+">Hello<\/p>/);
  });

  it('row 1051: preserves <style media> conditions and inline vs stylesheet cascade precedence', () => {
    const email = [
      '<style media="print">body { display: none !important; }</style>',
      '<style media="(max-width: 600px)">.col { width: 100%; }</style>',
      '<style media="print} body{display:none">p { opacity: 0; }</style>',
      '<style type="text/plain">p { visibility: hidden; }</style>',
      '<style>p#hero.card { color: white; background-color: rgb(10, 20, 30) !important; border-color: rgb(1, 2, 3) !important; } } .escape { color: red; }</style>',
      '<p id="hero" class="card" style="color: black; background-color: rgb(200, 200, 200); border-color: rgb(0, 128, 0) !important;">Message</p>',
    ].join('');
    const spec = buildReaderIframeSpec(email, { allowRemoteImages: false, readerTheme: 'light' });
    const linkMatch = spec.srcdoc.match(/<link rel="stylesheet" href="data:text\/css;base64,([^"]+)">/);
    assert.ok(linkMatch, 'data: stylesheet must be emitted');
    const decodedCss = Buffer.from(linkMatch[1], 'base64').toString('utf8');

    assert.ok(
      decodedCss.startsWith('@layer reader-base, email-inline-important, email-style, email-inline;'),
      'cascade layer order must put inline !important before email-style and normal inline after email-style',
    );
    assert.match(decodedCss, /@media print \{\s*body \{ display: none !important; \}\s*\}/, 'print-only style block must keep @media print');
    assert.match(decodedCss, /@media \(max-width: 600px\) \{\s*\.col \{ width: 100%; \}\s*\}/, 'responsive style block must keep its media query');
    assert.ok(!decodedCss.includes('opacity: 0'), 'malformed media query attempting brace escape must be dropped');
    assert.ok(!decodedCss.includes('visibility: hidden'), 'non-CSS <style type="text/plain"> must be ignored');
    assert.ok(decodedCss.includes('@layer email-inline-important {\n.cx-s-0{border-color: rgb(0, 128, 0) !important}\n}'), 'inline !important goes into email-inline-important layer');
    assert.ok(decodedCss.includes('@layer email-inline {\n.cx-s-0{color: black; background-color: rgb(200, 200, 200)}\n}'), 'normal inline declarations go into email-inline layer');
    assert.ok(decodedCss.includes('@layer email-style {'), 'email <style> rules go into email-style layer');
    assert.ok(!decodedCss.includes('} } .escape'), 'stray closing brace inside <style> must be stripped so it cannot break out of @layer email-style');
  });
});

describe('Remote-image allowlist state transitions', () => {
  it('handles default block, per-message load once, per-sender always allow, and revoke', () => {
    const policy = createRemoteImagePolicy();

    // Blocked by default
    assert.equal(policy.isAllowed('msg-1', 'news@acme.test', true), false);
    assert.equal(policy.isAllowed('msg-2', 'news@acme.test', true), false);

    // Load once applies ONLY to msg-1
    policy.loadOnce('msg-1');
    assert.equal(policy.isAllowed('msg-1', 'news@acme.test', true), true);
    assert.equal(policy.isAllowed('msg-2', 'news@acme.test', true), false);

    // Always allow sender applies to all messages from that sender (case/angle-bracket normalized)
    policy.allowSender('Acme News <NEWS@ACME.TEST>');
    assert.equal(policy.isAllowed('msg-2', 'news@acme.test', true), true);
    assert.equal(policy.isAllowed('msg-3', 'other@evil.test', true), false);
    assert.deepEqual(policy.listAllowedSenders(), ['news@acme.test']);

    // Clearing transient keeps persisted sender allowlist
    policy.clearTransient();
    assert.equal(policy.isAllowed('msg-1', 'news@acme.test', true), true);

    // Revoking sender restores blocking
    policy.revokeSender('news@acme.test');
    assert.equal(policy.isAllowed('msg-2', 'news@acme.test', true), false);
    assert.deepEqual(policy.listAllowedSenders(), []);

    // Disabling global block allows everything
    assert.equal(policy.isAllowed('msg-3', 'other@evil.test', false), true);
  });
});

describe('Composer attachment chunking (<= 256 KiB per mail_attachment_stage call)', () => {
  it('splits large binary buffers into bounded <= 256 KiB chunks with exact offsets and final flag', () => {
    const totalLen = 600 * 1024 + 13; // > 2 chunks, < 3 chunks
    const bytes = new Uint8Array(totalLen);
    for (let i = 0; i < totalLen; i += 1) bytes[i] = i % 251;

    const chunks = chunkBytesForStaging(bytes, {
      filename: 'report.pdf',
      contentType: 'application/pdf',
      disposition: 'attachment',
    });

    assert.equal(chunks.length, 3);
    assert.equal(chunks[0].offset, 0);
    assert.equal(chunks[0].final, false);
    assert.equal(chunks[1].offset, MAX_ATTACHMENT_CHUNK_BYTES);
    assert.equal(chunks[1].final, false);
    assert.equal(chunks[2].offset, MAX_ATTACHMENT_CHUNK_BYTES * 2);
    assert.equal(chunks[2].final, true);

    // Verify each raw chunk <= 256 KiB and round-trips identically
    const reassembled = [];
    for (const c of chunks) {
      const raw = Buffer.from(c.dataBase64, 'base64');
      assert.ok(raw.length <= MAX_ATTACHMENT_CHUNK_BYTES);
      reassembled.push(raw);
    }
    const merged = Buffer.concat(reassembled);
    assert.equal(merged.length, totalLen);
    assert.deepEqual(new Uint8Array(merged), bytes);
  });

  it('handles empty files and threads uploadId across stageAttachmentChunks RPC calls', async () => {
    const calls = [];
    const mockCall = async (method, input) => {
      calls.push({ method, input });
      return {
        uploadId: input.uploadId || 'part-abc123',
        bytesReceived: input.offset + Buffer.from(input.dataBase64, 'base64').length,
        ...(input.final ? { part: { stagedPartId: 'part-abc123', filename: input.filename } } : {}),
      };
    };

    const big = new Uint8Array(MAX_ATTACHMENT_CHUNK_BYTES + 100);
    const res = await stageAttachmentChunks(mockCall, big, { filename: 'photo.png', contentType: 'image/png' });
    assert.equal(calls.length, 2);
    assert.equal(calls[0].method, 'mail_attachment_stage');
    assert.equal(calls[0].input.uploadId, undefined);
    assert.equal(calls[1].input.uploadId, 'part-abc123');
    assert.equal(res.part.stagedPartId, 'part-abc123');

    const emptyChunks = chunkBytesForStaging(new Uint8Array(0), { filename: 'empty.txt' });
    assert.equal(emptyChunks.length, 1);
    assert.equal(emptyChunks[0].final, true);
    assert.equal(emptyChunks[0].offset, 0);
  });
});

describe('Keyboard shortcut dispatch', () => {
  it('maps core navigation and mail shortcuts when focus is outside form controls', () => {
    const cases = [
      ['j', 'next_message'],
      ['k', 'prev_message'],
      ['e', 'archive'],
      ['#', 'delete'],
      ['r', 'reply'],
      ['a', 'reply_all'],
      ['f', 'forward'],
      ['c', 'compose'],
      ['s', 'star'],
      ['/', 'focus_search'],
      ['u', 'undo'],
      ['?', 'help'],
      ['Escape', 'escape'],
    ];
    for (const [key, expected] of cases) {
      assert.equal(
        resolveKeyboardShortcut({ key, target: { tagName: 'BODY' } }),
        expected,
        `expected key "${key}" -> "${expected}"`,
      );
    }
  });

  it('ignores shortcuts inside text inputs, contenteditable, with modifiers, or while modal is open (except Escape)', () => {
    assert.equal(resolveKeyboardShortcut({ key: 'c', target: { tagName: 'INPUT' } }), null);
    assert.equal(resolveKeyboardShortcut({ key: 'r', target: { tagName: 'TEXTAREA' } }), null);
    assert.equal(resolveKeyboardShortcut({ key: 'e', target: { tagName: 'DIV', isContentEditable: true } }), null);
    assert.equal(resolveKeyboardShortcut({ key: 'c', ctrlKey: true, target: { tagName: 'BODY' } }), null);
    assert.equal(resolveKeyboardShortcut({ key: 'r', metaKey: true, target: { tagName: 'BODY' } }), null);
    assert.equal(resolveKeyboardShortcut({ key: 'c', target: { tagName: 'BODY' } }, { modalOpen: true }), null);
    assert.equal(resolveKeyboardShortcut({ key: 'Escape', target: { tagName: 'INPUT' } }, { modalOpen: true }), null);
    assert.equal(resolveKeyboardShortcut({ key: 'Escape', target: { tagName: 'DIV' } }, { modalOpen: true }), 'escape');
  });
});

describe('Outbox state action mapping & summary counts', () => {
  it('maps paused_rebind, partial_failure, uncertain, queued, and sending to exact actions and reconcile RPCs', () => {
    const rebindActs = getOutboxActionsForRow({ status: 'paused_rebind' });
    assert.deepEqual(rebindActs.map((a) => a.label), ['Send with new account', 'Discard']);
    assert.deepEqual(buildOutboxReconcileInput('out-1', 'send_new_account', 'paused_rebind'), {
      resolveOutboxId: 'out-1',
      resolution: 'send_again',
    });
    assert.deepEqual(buildOutboxReconcileInput('out-1', 'discard', 'paused_rebind'), {
      resolveOutboxId: 'out-1',
      resolution: 'discard',
    });

    const partialActs = getOutboxActionsForRow({ status: 'partial_failure' });
    assert.deepEqual(partialActs.map((a) => a.label), ['Retry failed', 'Discard']);
    assert.deepEqual(buildOutboxReconcileInput('out-2', 'retry_failed', 'partial_failure'), {
      resolveOutboxId: 'out-2',
      resolution: 'retry_rejected',
    });

    const uncertainActs = getOutboxActionsForRow({ status: 'uncertain' });
    assert.deepEqual(uncertainActs.map((a) => a.label), ['Mark as sent', 'Send again', 'Discard']);
    assert.deepEqual(buildOutboxReconcileInput('out-3', 'mark_sent', 'uncertain'), {
      resolveOutboxId: 'out-3',
      resolution: 'mark_sent',
    });
    assert.deepEqual(buildOutboxReconcileInput('out-3', 'send_again', 'uncertain'), {
      resolveOutboxId: 'out-3',
      resolution: 'send_again',
    });

    assert.deepEqual(getOutboxActionsForRow({ status: 'sending' }), []);
  });

  it('summarizes outbox counts accurately for the rail badge', () => {
    const counts = summarizeOutboxCounts([
      { status: 'queued' },
      { status: 'partial_failure' },
      { status: 'paused_rebind' },
      { status: 'uncertain' },
      { status: 'sent' },
    ]);
    assert.equal(counts.total, 4);
    assert.equal(counts.queued, 1);
    assert.equal(counts.partial_failure, 1);
    assert.equal(counts.paused_rebind, 1);
    assert.equal(counts.uncertain, 1);
    assert.equal(counts.needsAttention, 3);
  });
});

describe('Structured search, folder tree, port validation, signature & threading helpers', () => {
  it('parses structured search tokens alongside FTS5 terms', () => {
    const parsed = parseSearchQuery('from:alice@example.com is:unread has:attachment invoice Q4');
    assert.equal(parsed.from, 'alice@example.com');
    assert.equal(parsed.unreadOnly, true);
    assert.equal(parsed.hasAttachment, true);
    assert.equal(parsed.query, 'invoice Q4');
  });

  it('validates supported IMAP/SMTP ports and rejects unsupported ports with UNSUPPORTED_PORT', () => {
    for (const p of [143, 465, 587, 993, 2525]) {
      assert.equal(validateMailPort(p).ok, true);
    }
    const bad = validateMailPort(2526, 'SMTP');
    assert.equal(bad.ok, false);
    assert.equal(bad.code, 'UNSUPPORTED_PORT');
  });

  it('builds nested folder trees and filters by name', () => {
    const tree = buildFolderTree([
      { path: 'INBOX', specialUse: 'inbox', delimiter: '/' },
      { path: 'Projects', delimiter: '/' },
      { path: 'Projects/Mail', delimiter: '/' },
    ]);
    assert.equal(tree.length, 2);
    assert.equal(tree[0].path, 'INBOX');
    assert.equal(tree[1].children.length, 1);
    assert.equal(tree[1].children[0].label, 'Mail');

    const filtered = buildFolderTree(
      [
        { path: 'INBOX', delimiter: '/' },
        { path: 'Receipts', delimiter: '/' },
      ],
      'rec',
    );
    assert.equal(filtered.length, 1);
    assert.equal(filtered[0].path, 'Receipts');
  });

  it('places signature above or below quoted text and extracts auth results', () => {
    const orig = { from: { name: 'Bob', address: 'bob@example.com' }, dateMs: 1700000000000, textBody: 'Hi there' };
    const above = composeBodyWithSignatureAndQuote({
      replyMode: 'reply',
      originalMessage: orig,
      signatureText: 'Alice',
      signaturePosition: 'above_quote',
    });
    const below = composeBodyWithSignatureAndQuote({
      replyMode: 'reply',
      originalMessage: orig,
      signatureText: 'Alice',
      signaturePosition: 'below_quote',
    });
    assert.ok(above.indexOf('-- \nAlice') < above.indexOf('> Hi there'));
    assert.ok(below.indexOf('> Hi there') < below.indexOf('-- \nAlice'));

    const auth = parseAuthResultsSummary('Authentication-Results: mx.example; spf=pass dkim=pass dmarc=fail');
    assert.deepEqual(auth, { spf: 'pass', dkim: 'pass', dmarc: 'fail' });
  });

  it('groups threads and sorts messages cleanly', () => {
    const grouped = groupMessagesByThread([
      { id: 'm1', threadId: 't1', dateMs: 100, unread: false, subject: 'B' },
      { id: 'm2', threadId: 't1', dateMs: 200, unread: true, subject: 'B' },
      { id: 'm3', threadId: 't2', dateMs: 150, unread: false, subject: 'A' },
    ], true);
    assert.equal(grouped.length, 2);
    const bySubj = sortMessageItems(grouped, 'subject', 'asc');
    assert.equal(bySubj[0].subject, 'A');
    assert.equal(bySubj[1].threadCount, 2);
    assert.equal(bySubj[1].unread, true);
    assert.deepEqual(bySubj[1].threadMessageIds, ['m1', 'm2']);
  });
});

describe('M3 real entry-point flows (HTML paging, thread paging, schedule send, SQLite prefs, links)', () => {
  it('strips iframe link navigation and detects deceptive links for openLink handoff', () => {
    const html = '<p><a href="https://evil.test/login">https://paypal.com/verify</a> and <a href="https://docs.chariox.com/mail">Read docs</a></p>';
    const spec = buildReaderIframeSpec(html, { allowRemoteImages: false, readerTheme: 'light' });
    assert.ok(!/<a\b[^>]*\shref=/i.test(spec.srcdoc), 'iframe srcdoc must not contain navigable link href attributes');
    assert.ok(!/\shref="https?:/i.test(spec.srcdoc), 'iframe srcdoc must not contain external href attributes');
    assert.ok(spec.srcdoc.includes('data-external-href="https://evil.test/login"'));

    const links = extractLinksFromHtml(html);
    assert.equal(links.length, 2);
    assert.equal(links[0].deceptive, true);
    assert.equal(links[1].deceptive, false);
    assert.equal(isDeceptiveLink('paypal.com', 'https://evil.test/x'), true);
    assert.equal(isDeceptiveLink('paypal.com', 'https://www.paypal.com/x'), false);
  });

  it('pages >10-message threads, reassembles >40 KiB HTML, defers schedule-send, and persists SQLite identities & allowlist', async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-m3-e2e-'));
    try {
      const db = new MailDatabase(dir);
      const smtpSent = [];
      const outbox = new MailOutboxService({
        db,
        createSmtpTransport: () => ({
          transporter: {
            sendMail: async (msg) => {
              smtpSent.push(msg);
              return { accepted: ['bob@example.test'], rejected: [], messageId: '<sent@test>' };
            },
            close: () => {},
          },
          authState: {},
        }),
        createImapClient: () => ({
          connect: async () => {},
          logout: async () => {},
          close: () => {},
          list: async () => [],
          append: async () => {},
        }),
      });
      const uiActions = loadUiActionsFromDisk(path.resolve(path.dirname(new URL(import.meta.url).pathname), '..'));
      const actions = new MailActions({ db, outbox, uiActions });

      db.upsertAccount({
        id: 'acct-1',
        email: 'alice@example.test',
        displayName: 'Alice',
        authKind: 'app_password',
        vaultAccountLabel: 'work',
        vaultBindingId: 'vb-m3-1',
        imap: { host: 'imap.example.test', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.example.test', port: 465, tls: true, starttls: false },
      });
      db.upsertFolder({ id: 'acct-1::INBOX', accountId: 'acct-1', path: 'INBOX', specialUse: 'inbox' });

      // 1. Insert 13 messages in one thread (oldest -> newest) and verify cursor pagination reaches msg #13
      for (let i = 1; i <= 13; i += 1) {
        db.upsertMessage(
          {
            id: `msg-${i}`,
            occurrenceId: `evt1.${1700000000000 + i}.00000000000000000000000000000000000000000000000000000000000000${String(i).padStart(2, '0')}`,
            accountId: 'acct-1',
            vaultBindingId: 'vb-m3-1',
            folderId: 'acct-1::INBOX',
            uid: i,
            messageId: `<m${i}@example.test>`,
            threadId: 'thread-long',
            subject: 'Long thread',
            from: { name: 'Bob', address: 'bob@example.test' },
            to: [{ name: 'Alice', address: 'alice@example.test' }],
            dateMs: 1700000000000 + i * 1000,
            arrivalMs: 1700000000000 + i * 1000,
            snippet: `Reply ${i}`,
            flags: [],
          },
          { textBody: `Body ${i}`, htmlBody: `<p>Body ${i}</p>` },
        );
      }
      const page1 = actions.mailRead({ threadId: 'thread-long', messageCursor: 0, messageLimit: 10 });
      assert.equal(page1.messages.length, 10);
      assert.equal(page1.nextMessageCursor, 10);
      const page2 = actions.mailRead({ threadId: 'thread-long', messageCursor: page1.nextMessageCursor, messageLimit: 10 });
      assert.equal(page2.messages.length, 3);
      assert.equal(page2.nextMessageCursor, undefined);
      assert.equal(page2.messages[page2.messages.length - 1].id, 'msg-13');

      // 2. > 40 KiB HTML message returns nextHtmlOffset and reassembles completely
      const bigHtml = `<div>${'<p>Newsletter paragraph content 0123456789.</p>'.repeat(1200)}</div>`;
      db.upsertMessage(
        {
          id: 'msg-big-html',
          occurrenceId: 'evt1.1700000099000.1111111111111111111111111111111111111111111111111111111111111111',
          accountId: 'acct-1',
          vaultBindingId: 'vb-m3-1',
          folderId: 'acct-1::INBOX',
          uid: 99,
          messageId: '<big@example.test>',
          threadId: 'thread-big',
          subject: 'Big Newsletter',
          from: { name: 'News', address: 'news@example.test' },
          to: [{ name: 'Alice', address: 'alice@example.test' }],
          dateMs: 1700000099000,
          arrivalMs: 1700000099000,
          snippet: 'Big HTML',
          flags: [],
        },
        { textBody: 'plain', htmlBody: bigHtml },
      );
      let assembled = '';
      let htmlCursor = 0;
      let chunks = 0;
      for (;;) {
        const res = actions.mailRead({ messageId: 'msg-big-html', htmlOffset: htmlCursor, htmlLimit: 16 * 1024 });
        const m = res.messages[0];
        assembled += m.sanitizedHtmlExcerpt || '';
        chunks += 1;
        if (m.nextHtmlOffset == null) break;
        htmlCursor = m.nextHtmlOffset;
      }
      assert.ok(chunks >= 3, `expected multi-chunk HTML continuation, got ${chunks}`);
      assert.ok(assembled.includes('Newsletter paragraph content 0123456789.'));
      assert.ok(assembled.endsWith('</div>'));

      // 3. SQLite identities + remote_image_allowlist + disabledAgentActions round-trip
      const prefRes = actions.mailPreferences({
        update: {
          disabledAgentActions: ['mail_delete'],
          identitiesByAccount: {
            'acct-1': [
              { id: 'id-work', accountId: 'acct-1', name: 'Alice CEO', email: 'ceo@example.test', replyTo: 'reply@example.test', isDefault: true },
            ],
          },
          allowRemoteImageSender: { accountId: 'acct-1', senderAddress: 'news@example.test' },
        },
      });
      assert.equal(prefRes.identitiesByAccount['acct-1'][0].name, 'Alice CEO');
      assert.equal(prefRes.remoteImageAllowlist.length, 1);
      assert.equal(prefRes.remoteImageAllowlist[0].accountId, 'acct-1');
      assert.equal(prefRes.remoteImageAllowlist[0].senderAddress, 'news@example.test');

      const vs = actions.viewState();
      assert.deepEqual(vs.disabledAgentActions, ['mail_delete']);
      assert.ok(!actions.viewActions().some((a) => a.name === 'mail_delete'));

      // 4. Draft uses selected SQLite identity for From and can be undone (discarded) cleanly
      const draft = actions.mailDraft({
        accountId: 'acct-1',
        identityId: 'id-work',
        to: ['bob@example.test'],
        subject: 'Scheduled hello',
        textBody: 'See you tomorrow!',
      });
      assert.equal(draft.sendSnapshot.from, 'Alice CEO <ceo@example.test>');
      assert.ok(draft.undoToken.startsWith('draft:'));

      // 5. Schedule send defers delivery, surfaces Scheduled for in preview, and auto-dispatches when due
      const futureMs = Date.now() + 3_600_000;
      const preview = actions.mailSendPreview({ ...draft.sendSnapshot, sendAfterMs: futureMs });
      assert.ok(
        preview.rows.some((r) => r.label === 'Scheduled for' && r.value.includes('T')),
        'mailSendPreview must display Scheduled for timestamp',
      );
      const schedRes = await actions.mailSend({ ...draft.sendSnapshot, sendAfterMs: futureMs });
      assert.equal(schedRes.sent, false);
      assert.equal(schedRes.scheduled, true);
      assert.equal(schedRes.status, 'queued');
      assert.equal(smtpSent.length, 0);
      await outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true });
      assert.equal(smtpSent.length, 0, 'reconcileOutbox must not prematurely send future-scheduled mail');

      // Short scheduled delay dispatches automatically via outbox due timer with NO manual reconcile call
      const dueDraft = actions.mailDraft({
        accountId: 'acct-1',
        identityId: 'id-work',
        to: ['bob@example.test'],
        subject: 'Auto-dispatched scheduled hello',
        textBody: 'Sent when timer expires!',
      });
      const dueMs = Date.now() + 75;
      const dueRes = await actions.mailSend({ ...dueDraft.sendSnapshot, sendAfterMs: dueMs });
      assert.equal(dueRes.scheduled, true);
      assert.equal(smtpSent.length, 0);
      for (let i = 0; i < 30 && smtpSent.length === 0; i += 1) {
        await new Promise((r) => setTimeout(r, 25));
      }
      assert.equal(smtpSent.length, 1, 'due scheduled message must send automatically without manual reconcile');
      assert.equal(db.getOutboxRow(dueRes.outboxId)?.status, 'sent');
      outbox.stopScheduledTimer();

      // 6. Discarding a saved draft deletes it from SQLite via mailUndo
      const draft2 = actions.mailDraft({
        accountId: 'acct-1',
        to: [],
        subject: 'Unsent draft',
        textBody: 'Keep me safe until discard',
      });
      assert.ok(db.getDraft(draft2.draftId));
      const undoRes = actions.mailUndo({ undoToken: draft2.undoToken });
      assert.equal(undoRes.undone, true);
      assert.equal(db.getDraft(draft2.draftId), null);

      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
