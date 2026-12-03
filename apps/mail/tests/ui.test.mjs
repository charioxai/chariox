import assert from 'node:assert/strict';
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
  getOutboxActionsForRow,
  parseAuthResultsSummary,
  parseSearchQuery,
  resolveKeyboardShortcut,
  stageAttachmentChunks,
  summarizeOutboxCounts,
  validateMailPort,
} from '../ui/components/utils.mjs';
import { groupMessagesByThread, sortMessageItems } from '../ui/components/message-list.mjs';

describe('HTML iframe sandbox & strict CSP generation', () => {
  it('generates strict default CSP blocking remote images and empty sandbox attribute', () => {
    const html = '<p>Hello</p><script>alert(1)</script><img src="https://tracker.test/pixel.png" onerror="evil()" /><a href="javascript:alert(2)">click</a>';
    const spec = buildReaderIframeSpec(html, { allowRemoteImages: false, readerTheme: 'dark' });

    assert.equal(spec.sandbox, '');
    assert.equal(spec.referrerPolicy, 'no-referrer');
    assert.equal(
      spec.csp,
      "default-src 'none'; style-src 'unsafe-inline'; img-src data: cid:; font-src data:;",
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
      "default-src 'none'; style-src 'unsafe-inline'; img-src data: cid: https: http:; font-src data:;",
    );
    assert.ok(allowedSpec.srcdoc.includes('src="https://cdn.example.com/hero.jpg"'));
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
    assert.equal(resolveKeyboardShortcut({ key: 'Escape', target: { tagName: 'INPUT' } }, { modalOpen: true }), 'escape');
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
  });
});
