import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import {
  MAX_ATTACHMENT_CHUNK_BYTES,
  applyFlagPatchToSelection,
  buildFolderTree,
  buildOutboxReconcileInput,
  buildReaderIframeSpec,
  blockedImageUrls,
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
import { createComposerController } from '../ui/components/composer.mjs';

describe('HTML iframe sandbox & strict CSP generation', () => {
  it('generates strict default CSP blocking remote images and empty sandbox attribute', () => {
    const html = '<p>Hello</p><script>alert(1)</script><img src="https://tracker.test/pixel.png" onerror="evil()" /><a href="javascript:alert(2)">click</a>';
    const spec = buildReaderIframeSpec(html, { readerTheme: 'dark' });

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
    assert.ok(spec.srcdoc.includes('class="chx-blocked-img chx-blocked-img-unsized"'));
    assert.ok(!spec.srcdoc.includes('tracker.test'), 'a blocked image URL never reaches the frame');
    // HTML the runtime already blocked (data-blocked-src) is blocked once, never double-prefixed.
    const again = buildReaderIframeSpec('<img data-blocked-src="https://tracker.test/pixel.png" width="10" height="10">', {});
    assert.equal(again.blockedCount, 1);
    assert.equal((again.srcdoc.match(/class="chx-blocked-img cx-s-\d+"/g) ?? []).length, 1);
    assert.ok(!again.srcdoc.includes('data-blocked-data-blocked'));
  });

  it('shows only kernel-loaded images, as data: URLs, and never widens img-src', () => {
    const preSanitized = '<p>Newsletter</p><img data-blocked-src="https://cdn.example.com/hero.jpg?a=1&amp;b=2" alt="hero"><img src="https://cdn.example.com/big.png" width="600" height="300" alt="banner"><img data-blocked-src="https://cdn.example.com/evil.png" alt="x">';
    assert.deepEqual(blockedImageUrls(preSanitized), [
      'https://cdn.example.com/hero.jpg?a=1&b=2',
      'https://cdn.example.com/big.png',
      'https://cdn.example.com/evil.png',
    ]);
    const blockedSpec = buildReaderIframeSpec(preSanitized, {});
    assert.equal(blockedSpec.blockedCount, 3);
    const loadedImages = new Map([
      ['https://cdn.example.com/hero.jpg?a=1&b=2', { status: 'loaded', data_url: 'data:image/jpeg;base64,/9j/AAAA' }],
      ['https://cdn.example.com/big.png', { status: 'too_large', limit_bytes: 690000 }],
      ['https://cdn.example.com/evil.png', { status: 'loaded', data_url: 'javascript:alert(1)' }],
    ]);
    const spec = buildReaderIframeSpec(preSanitized, { loadedImages });
    assert.equal(spec.csp, buildSafeHtmlCsp());
    assert.equal(buildSafeHtmlCsp(), "default-src 'none'; style-src data:; img-src data: cid:; font-src data:;");
    assert.ok(spec.srcdoc.includes('<img src="data:image/jpeg;base64,/9j/AAAA" alt="hero">'));
    assert.ok(spec.srcdoc.includes('aria-label="Image too large to load"'));
    assert.ok(spec.srcdoc.includes('<span class="chx-blocked-img-note">Image too large to load</span>'));
    assert.ok(!spec.srcdoc.includes('javascript:'), 'only a data:image URL is ever used as a source');
    assert.ok(!/src="https?:/.test(spec.srcdoc), 'no remote address reaches the frame');
    assert.equal(spec.blockedCount, 2);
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
    const spec = buildReaderIframeSpec(styledEmail, { readerTheme: 'light' });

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
    const spec = buildReaderIframeSpec(email, { readerTheme: 'light' });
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

function readerCss(spec) {
  assert.doesNotMatch(spec.srcdoc, /\sstyle\s*=/i);
  const link = spec.srcdoc.match(/<link rel="stylesheet" href="data:text\/css;base64,([^"]+)">/);
  assert.ok(link);
  return Buffer.from(link[1], 'base64').toString('utf8');
}

describe('Blocked remote images (row 961)', () => {
  it('shows each blocked image as a neutral box of its size with its alt text, never a broken image', () => {
    // The two remote images of Google's "new sign-in" security alert, as the runtime stores them.
    const stored = '<img data-blocked-src="https://www.gstatic.com/images/branding/googlelogo/2x/googlelogo_color_74x24dp.png" width="74" height="24" alt="Google">'
      + '<img width="20" height="20" style="border-radius: 50%" data-blocked-src="https://lh3.googleusercontent.com/a/x=s96-c" alt="">';
    const spec = buildReaderIframeSpec(stored, {});
    assert.equal(spec.blockedCount, 2);
    assert.ok(!/<img\b/i.test(spec.srcdoc), 'no sourceless <img> is left to paint as broken');
    assert.ok(spec.srcdoc.includes('<span class="chx-blocked-img cx-s-0" role="img" aria-label="Google" title="Google"></span>'));
    assert.ok(spec.srcdoc.includes('<span class="chx-blocked-img cx-s-1" aria-hidden="true"></span>'));
    assert.ok(readerCss(spec).includes('.cx-s-0{width:74px; height:24px}'));
    assert.ok(readerCss(spec).includes('.cx-s-1{width:20px; height:20px}'));
    assert.ok(readerCss(spec).includes('.chx-blocked-img{display:inline-block;'));

    const logo = 'https://www.gstatic.com/images/branding/googlelogo/2x/googlelogo_color_74x24dp.png';
    const avatar = 'https://lh3.googleusercontent.com/a/x=s96-c';
    const loaded = buildReaderIframeSpec(stored, {
      loadedImages: new Map([
        [logo, { status: 'loaded', data_url: 'data:image/png;base64,iVBORw0KGgo=' }],
        [avatar, { status: 'loaded', data_url: 'data:image/png;base64,iVBORw0KGgo=' }],
      ]),
    });
    assert.equal(loaded.blockedCount, 0);
    assert.ok(loaded.srcdoc.includes('<img src="data:image/png;base64,iVBORw0KGgo=" width="74" height="24" alt="Google">'));
    assert.ok(!loaded.srcdoc.includes('<span class="chx-blocked-img'));
  });
});

describe('Blocked images that painted nothing stay invisible (row 961 review)', () => {
  it('drops tracking pixels, spacers and hidden images, sizes the rest as the mail asked', () => {
    const html = [
      '<img src="https://t.example/o.gif" width="1" height="1" alt="">',
      '<img data-blocked-src="https://t.example/zero.gif" width="0" alt="">',
      '<img data-blocked-src="https://t.example/pre.png" style="display:none" alt="preheader">',
      '<img data-blocked-src="https://t.example/spacer.gif" width="2" height="40">',
      '<img data-blocked-src="https://cdn.example/hero.jpg" width="100%" alt="Q&amp;A night">',
      '<img data-blocked-src="https://cdn.example/nosize.png" alt="logo">',
    ].join('');
    const spec = buildReaderIframeSpec(html, {});
    const boxes = spec.srcdoc.match(/<span class="chx-blocked-img[^"]*"[^>]*>/g) ?? [];
    assert.equal(boxes.length, 2, `only the hero and the unsized logo show a box: ${boxes.join(' | ')}`);
    assert.ok(boxes[0].includes('chx-blocked-img cx-s-0') && readerCss(spec).includes('.cx-s-0{width:100%}'), 'a percentage stays a percentage');
    assert.ok(boxes[0].includes('aria-label="Q&amp;A night"'), 'alt text is escaped once');
    assert.ok(!spec.srcdoc.includes('&amp;amp;'));
    assert.ok(boxes[1].startsWith('<span class="chx-blocked-img chx-blocked-img-unsized"'), 'the 16px minimum applies only without a size');
    assert.ok(readerCss(spec).includes('.chx-blocked-img-unsized{min-width:16px;min-height:16px;}'));
    assert.ok(!/<img\b/i.test(spec.srcdoc));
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
    const spec = buildReaderIframeSpec(html, { readerTheme: 'light' });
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

      // Row 961: an inline image (cid: already turned into data: at sync) that does not fit in the
      // rest of a part is never cut: the part ends before its tag, the next one carries it whole.
      const inlineImage = `<img src="data:image/png;base64,${'A'.repeat(12 * 1024)}" width="120" height="40" alt="logo">`;
      const inlineHtml = `<p>${'Intro text. '.repeat(400)}</p>${inlineImage}<p>after</p>`;
      db.upsertMessage(
        {
          id: 'msg-inline-img',
          occurrenceId: 'evt1.1700000098000.2222222222222222222222222222222222222222222222222222222222222222',
          accountId: 'acct-1',
          vaultBindingId: 'vb-m3-1',
          folderId: 'acct-1::INBOX',
          uid: 98,
          messageId: '<inline@example.test>',
          threadId: 'thread-inline',
          subject: 'Inline logo',
          from: { name: 'Brand', address: 'brand@example.test' },
          to: [{ name: 'Alice', address: 'alice@example.test' }],
          dateMs: 1700000098000,
          arrivalMs: 1700000098000,
          snippet: 'Inline',
          flags: [],
        },
        { textBody: 'plain', htmlBody: inlineHtml },
      );
      const parts = [];
      for (let offset = 0, guard = 0; guard < 20; guard += 1) {
        const m = actions.mailRead({ messageId: 'msg-inline-img', htmlOffset: offset, htmlLimit: 16 * 1024 }).messages[0];
        parts.push(m.sanitizedHtmlExcerpt || '');
        if (m.nextHtmlOffset == null) break;
        offset = m.nextHtmlOffset;
      }
      assert.ok(parts.length >= 2, 'the message needs more than one part');
      for (const part of parts) assert.ok(!/<[^>]*$/.test(part), `a part ends inside a tag: ...${part.slice(-80)}`);
      assert.ok(parts.some((part) => part.includes(inlineImage)), 'one part carries the whole inline image');
      assert.equal(parts.join(''), inlineHtml);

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

  it('row 962: applyFlagPatchToSelection updates selectedMessage and selectedThreadMessages for Star and Read/Unread toggles', () => {
    const state = {
      selectedMessage: { id: 'msg-1', unread: false, starred: false },
      selectedThreadMessages: [
        { id: 'msg-1', unread: false, starred: false },
        { id: 'msg-2', unread: false, starred: false },
      ],
    };
    applyFlagPatchToSelection(state, ['msg-1'], { starred: true });
    assert.equal(state.selectedMessage.starred, true);
    assert.equal(state.selectedThreadMessages[0].starred, true);
    assert.equal(state.selectedThreadMessages[1].starred, false);

    applyFlagPatchToSelection(state, ['msg-1'], { read: false, starred: false });
    assert.equal(state.selectedMessage.unread, true);
    assert.equal(state.selectedMessage.starred, false);
    assert.equal(state.selectedThreadMessages[0].unread, true);
    assert.equal(state.selectedThreadMessages[0].starred, false);
  });

  it('row 1360: Mail compose has a mic button, Listening/Stop/Transcribing UI, inline errors, blurs on phone, and inserts dictated text ready to send', async () => {
    const html = fs.readFileSync(path.resolve(import.meta.dirname, '../ui/index.html'), 'utf8');
    assert.match(html, /id="btn-compose-mic"/, 'index.html includes Mail compose mic button');
    assert.match(html, /id="cmp-dictation-bar"/, 'index.html includes Mail compose dictation status bar');
    assert.match(html, /id="cmp-dictation-error"/, 'index.html includes Mail compose dictation error container');

    // Minimal DOM stub for composer controller testing (no external jsdom needed)
    const makeEl = (tag = 'div') => {
      const listeners = new Map();
      const classes = new Set();
      const attrs = new Map();
      let blurred = 0;
      let focused = 0;
      const el = {
        tagName: tag.toUpperCase(),
        value: '',
        textContent: '',
        innerText: '',
        selectionStart: 0,
        selectionEnd: 0,
        disabled: false,
        checked: false,
        dataset: {},
        classList: {
          add: (...c) => c.forEach((x) => classes.add(x)),
          remove: (...c) => c.forEach((x) => classes.delete(x)),
          toggle: (c, force) => (force === undefined ? (classes.has(c) ? classes.delete(c) : classes.add(c)) : (force ? classes.add(c) : classes.delete(c))),
          contains: (c) => classes.has(c),
        },
        setAttribute: (k, v) => attrs.set(k, String(v)),
        getAttribute: (k) => attrs.get(k) ?? null,
        removeAttribute: (k) => attrs.delete(k),
        addEventListener: (t, fn) => {
          if (!listeners.has(t)) listeners.set(t, []);
          listeners.get(t).push(fn);
        },
        dispatchEvent: (evt) => {
          for (const fn of listeners.get(evt.type) || []) fn({ target: el, preventDefault() {}, ...evt });
        },
        click: () => { for (const fn of listeners.get('click') || []) fn({ target: el, preventDefault() {} }); },
        blur: () => { blurred += 1; },
        focus: () => { focused += 1; },
        get _blurred() { return blurred; },
        get _focused() { return focused; },
        querySelectorAll: () => [],
        append: () => {},
        insertBefore: () => {},
        replaceChildren: () => {},
      };
      return el;
    };

    const actions = [];
    let emitDictation = () => {};
    const plainEl = makeEl('textarea');
    const htmlEl = makeEl('div');
    const toInputEl = makeEl('input');
    const micBtn = makeEl('button');
    const barEl = makeEl('div');
    barEl.classList.add('hidden');
    const labelEl = makeEl('span');
    const stopBtn = makeEl('button');
    const errEl = makeEl('div');
    errEl.classList.add('hidden');
    const errTextEl = makeEl('span');
    const errDismissBtn = makeEl('button');

    const prevWindow = globalThis.window;
    const prevDocument = globalThis.document;
    const mediaQueries = [];
    globalThis.window = {
      matchMedia: (q) => {
        mediaQueries.push(q);
        return { matches: q === '(max-width: 767px)' };
      },
    };
    globalThis.document = {
      createElement: (tag) => makeEl(tag),
      activeElement: toInputEl,
    };
    try {
      const composer = createComposerController({
        modalEl: makeEl('div'),
        titleEl: makeEl('h2'),
        identitySelectEl: makeEl('select'),
        toWrapEl: makeEl('div'),
        toInputEl,
        ccWrapEl: makeEl('div'),
        ccInputEl: makeEl('input'),
        bccWrapEl: makeEl('div'),
        bccInputEl: makeEl('input'),
        subjectInputEl: makeEl('input'),
        modeToggleBtnEl: makeEl('button'),
        formatBarEl: makeEl('div'),
        plainTextareaEl: plainEl,
        htmlEditorEl: htmlEl,
        dropzoneEl: makeEl('div'),
        fileInputEl: makeEl('input'),
        attachmentsEl: makeEl('div'),
        readReceiptEl: makeEl('input'),
        scheduleInputEl: makeEl('input'),
        autosaveStatusEl: makeEl('span'),
        correspondentDatalistEl: makeEl('datalist'),
        saveDraftBtnEl: makeEl('button'),
        discardBtnEl: makeEl('button'),
        sendBtnEl: makeEl('button'),
        closeBtnEl: makeEl('button'),
        outboxModalEl: makeEl('div'),
        outboxListEl: makeEl('div'),
        outboxFlushBtnEl: makeEl('button'),
        outboxCloseBtnEl: makeEl('button'),
        micBtnEl: micBtn,
        dictationBarEl: barEl,
        dictationLabelEl: labelEl,
        dictationStopBtnEl: stopBtn,
        dictationErrorEl: errEl,
        dictationErrorTextEl: errTextEl,
        dictationErrorDismissBtnEl: errDismissBtn,
        dictation: {
          toggle: () => { actions.push('toggle'); return Promise.resolve({ ok: true }); },
          stop: () => { actions.push('stop'); return Promise.resolve({ ok: true }); },
          cancel: () => { actions.push('cancel'); return Promise.resolve({ ok: true }); },
          onEvent: (fn) => { emitDictation = fn; return () => {}; },
        },
        callBackend: async () => ({}),
        callbacks: {},
      });

      // Open composer before dictating (composer ignores events while closed)
      composer.open({ accounts: [{ id: 'a1', email: 'me@example.com' }], identitiesByAccount: { a1: [] } }, { mode: 'new' });
      plainEl.value = 'Hello';
      plainEl.selectionStart = 5;
      plainEl.selectionEnd = 5;

      // Clicking mic on phone blurs textarea and recipient input, and starts dictation
      micBtn.click();
      assert.deepEqual(actions, ['toggle']);
      assert.ok(mediaQueries.includes('(max-width: 767px)'), 'phone breakpoint matches < 768px');
      assert.ok(plainEl._blurred >= 1, 'tapping Mail compose mic on phone blurs the textarea');
      assert.ok(toInputEl._blurred >= 1, 'tapping Mail compose mic on phone also blurs recipient input');

      // Listening state shows bar + Stop button
      emitDictation({ phase: 'listening' });
      assert.equal(barEl.classList.contains('hidden'), false);
      assert.equal(barEl.dataset.dictationStatus, 'listening');
      assert.match(labelEl.textContent, /Listening/);
      assert.equal(micBtn.getAttribute('aria-pressed'), 'true');

      // Tapping Stop sends stop/toggle and transitions to Transcribing
      stopBtn.click();
      assert.equal(actions.at(-1), 'stop');
      emitDictation({ phase: 'transcribing' });
      assert.equal(barEl.dataset.dictationStatus, 'transcribing');
      assert.match(labelEl.textContent, /Transcribing/);

      // Final words insert into plain body ready to send without popping keyboard
      emitDictation({ phase: 'idle', words: 'from phone' });
      assert.equal(plainEl.value, 'Hello from phone');
      assert.equal(barEl.classList.contains('hidden'), true);
      assert.equal(plainEl._focused, 0, 'inserting words on phone does not focus textarea');

      // P2 #2: Opening Reply and dictating two consecutive turns stays above the quoted thread
      composer.open(
        { accounts: [{ id: 'a1', email: 'me@example.com' }], identitiesByAccount: { a1: [] } },
        { mode: 'reply', message: { id: 'm1', from: 'alice@example.com', subject: 'Hi', date: 'Mon', textBody: 'Original text' } },
      );
      // Simulate browser setting selectionStart to value.length after .value assignment
      plainEl.selectionStart = plainEl.value.length;
      plainEl.selectionEnd = plainEl.value.length;
      micBtn.click();
      emitDictation({ phase: 'listening' });
      emitDictation({ phase: 'idle', words: 'First turn.' });
      plainEl.selectionStart = plainEl.value.length;
      plainEl.selectionEnd = plainEl.value.length;
      micBtn.click();
      emitDictation({ phase: 'listening' });
      emitDictation({ phase: 'idle', words: 'Second turn.' });
      assert.ok(
        plainEl.value.startsWith('First turn. Second turn.\n\n'),
        `expected consecutive reply dictation turns above quote, got: ${JSON.stringify(plainEl.value)}`,
      );
      assert.match(plainEl.value, /> Original text/);

      // User moving selection resets nextPlainCaret to the new selection offset
      plainEl.value = 'Top\n\n> Quoted';
      plainEl.selectionStart = 3;
      plainEl.selectionEnd = 3;
      plainEl.dispatchEvent({ type: 'click' });
      micBtn.click();
      emitDictation({ phase: 'listening' });
      emitDictation({ phase: 'idle', words: 'edited' });
      assert.equal(plainEl.value, 'Top edited\n\n> Quoted');

      // Error surfaces cleanly in inline alert and dismisses
      emitDictation({ phase: 'idle', error: 'No speech was heard. Try the microphone again and speak clearly.' });
      assert.equal(errEl.classList.contains('hidden'), false);
      assert.match(errTextEl.textContent, /No speech was heard/i);
      errDismissBtn.click();
      assert.equal(errEl.classList.contains('hidden'), true);

      // P2 #3: Closing while dictation start is pending cancels recording and ignores stale events while closed
      const bodyBeforeClose = plainEl.value;
      micBtn.click();
      const cancelsBeforeClose = actions.filter((a) => a === 'cancel').length;
      composer.close();
      assert.ok(actions.filter((a) => a === 'cancel').length > cancelsBeforeClose, 'close() cancels pending dictation start');
      const cancelsAfterClose = actions.filter((a) => a === 'cancel').length;
      emitDictation({ phase: 'listening' });
      assert.ok(actions.filter((a) => a === 'cancel').length > cancelsAfterClose, 'late listening event while closed triggers cancel');
      assert.equal(barEl.classList.contains('hidden'), true, 'closed composer stays hidden on late listening');
      emitDictation({ phase: 'idle', words: 'stale words', error: 'stale error' });
      assert.equal(plainEl.value, bodyBeforeClose, 'stale words after close do not mutate body');
      assert.equal(errEl.classList.contains('hidden'), true, 'stale error after close stays hidden');
    } finally {
      globalThis.window = prevWindow;
      globalThis.document = prevDocument;
    }
  });

  it('row 1360 P2: Mail compose dictation in Rich HTML mode preserves existing HTML markup and links', async () => {
    // Lightweight DOM tree stub supporting childNodes, text nodes, contains, and Ranges
    const makeNode = (kind, tagOrText, doc) => {
      const listeners = new Map();
      const classes = new Set();
      const attrs = new Map();
      const node = {
        nodeType: kind === 'text' ? 3 : 1,
        tagName: kind === 'text' ? undefined : tagOrText.toUpperCase(),
        data: kind === 'text' ? tagOrText : undefined,
        parentNode: null,
        childNodes: [],
        ownerDocument: doc,
        value: '',
        disabled: false,
        checked: false,
        dataset: {},
        get textContent() {
          if (this.nodeType === 3) return this.data;
          return this.childNodes.map((c) => c.textContent).join('');
        },
        set textContent(v) {
          if (this.nodeType === 3) {
            this.data = String(v);
          } else {
            this.childNodes = v ? [makeNode('text', String(v), doc)] : [];
            for (const c of this.childNodes) c.parentNode = this;
          }
        },
        get innerText() { return this.textContent; },
        get lastElementChild() {
          for (let i = this.childNodes.length - 1; i >= 0; i -= 1) {
            if (this.childNodes[i].nodeType === 1) return this.childNodes[i];
          }
          return null;
        },
        appendChild(child) {
          child.parentNode = this;
          this.childNodes.push(child);
          return child;
        },
        insertBefore(child, ref) {
          child.parentNode = this;
          const idx = ref ? this.childNodes.indexOf(ref) : -1;
          if (idx === -1) this.childNodes.push(child);
          else this.childNodes.splice(idx, 0, child);
          return child;
        },
        replaceChildren(...nodes) {
          this.childNodes = [];
          for (const n of nodes) this.appendChild(n);
        },
        contains(target) {
          if (target === this) return true;
          return this.childNodes.some((c) => c === target || (c.contains && c.contains(target)));
        },
        classList: {
          add: (...c) => c.forEach((x) => classes.add(x)),
          remove: (...c) => c.forEach((x) => classes.delete(x)),
          toggle: (c, force) => (force === undefined ? (classes.has(c) ? classes.delete(c) : classes.add(c)) : (force ? classes.add(c) : classes.delete(c))),
          contains: (c) => classes.has(c),
        },
        setAttribute: (k, v) => attrs.set(k, String(v)),
        getAttribute: (k) => attrs.get(k) ?? null,
        removeAttribute: (k) => attrs.delete(k),
        addEventListener: (t, fn) => {
          if (!listeners.has(t)) listeners.set(t, []);
          listeners.get(t).push(fn);
        },
        click: () => { for (const fn of listeners.get('click') || []) fn({ target: node, preventDefault() {} }); },
        blur: () => {},
        focus: () => {},
        querySelectorAll: () => [],
      };
      return node;
    };

    const makeRange = () => ({
      startContainer: null,
      startOffset: 0,
      endContainer: null,
      endOffset: 0,
      commonAncestorContainer: null,
      selectNodeContents(el) {
        this.startContainer = el;
        this.startOffset = 0;
        this.endContainer = el;
        this.endOffset = el.childNodes.length;
        this.commonAncestorContainer = el;
      },
      setStart(node, offset) { this.startContainer = node; this.startOffset = offset; this.commonAncestorContainer = node; },
      setEnd(node, offset) { this.endContainer = node; this.endOffset = offset; },
      setStartAfter(node) {
        const parent = node.parentNode;
        const idx = parent.childNodes.indexOf(node) + 1;
        this.startContainer = parent;
        this.startOffset = idx;
        this.endContainer = parent;
        this.endOffset = idx;
        this.commonAncestorContainer = parent;
      },
      collapse(toStart) {
        if (toStart) { this.endContainer = this.startContainer; this.endOffset = this.startOffset; }
        else { this.startContainer = this.endContainer; this.startOffset = this.endOffset; }
      },
      cloneRange() {
        return Object.assign(makeRange(), {
          startContainer: this.startContainer,
          startOffset: this.startOffset,
          endContainer: this.endContainer,
          endOffset: this.endOffset,
          commonAncestorContainer: this.commonAncestorContainer,
        });
      },
      deleteContents() {},
      insertNode(newNode) {
        const parent = this.startContainer;
        const ref = parent.childNodes[this.startOffset] || null;
        parent.insertBefore(newNode, ref);
      },
      toString() {
        const textOfSlice = (el, from, to) => el.childNodes.slice(from, to).map((c) => c.textContent).join('');
        if (this.startContainer === this.endContainer && this.startContainer?.nodeType === 1) {
          return textOfSlice(this.startContainer, this.startOffset, this.endOffset);
        }
        // Range from root start (0) to child (endContainer, endOffset)
        if (this.startContainer?.nodeType === 1 && this.startOffset === 0 && this.endContainer?.parentNode === this.startContainer) {
          const idx = this.startContainer.childNodes.indexOf(this.endContainer);
          return textOfSlice(this.startContainer, 0, idx) + textOfSlice(this.endContainer, 0, this.endOffset);
        }
        // Range from child (startContainer, startOffset) to root end
        if (this.endContainer?.nodeType === 1 && this.startContainer?.parentNode === this.endContainer) {
          const idx = this.endContainer.childNodes.indexOf(this.startContainer);
          return textOfSlice(this.startContainer, this.startOffset, this.startContainer.childNodes.length)
            + textOfSlice(this.endContainer, idx + 1, this.endOffset);
        }
        return '';
      },
    });

    const doc = {
      activeElement: null,
      createElement(tag) { return makeNode('el', tag, doc); },
      createTextNode(text) { return makeNode('text', text, doc); },
      createRange() { return makeRange(); },
    };

    const prevWin = globalThis.window;
    const prevDoc = globalThis.document;
    globalThis.window = { matchMedia: () => ({ matches: true }), getSelection: () => ({ rangeCount: 0 }) };
    globalThis.document = doc;
    try {
      const mk = (tag) => doc.createElement(tag);
      const modeBtn = mk('button');
      const plainEl = mk('textarea');
      const htmlEl = mk('div');
      const micBtn = mk('button');
      const barEl = mk('div');
      barEl.classList.add('hidden');
      const errEl = mk('div');
      errEl.classList.add('hidden');

      let emitDictation = () => {};
      const composer = createComposerController({
        modalEl: mk('div'),
        titleEl: mk('h2'),
        identitySelectEl: mk('select'),
        toWrapEl: mk('div'),
        toInputEl: mk('input'),
        ccWrapEl: mk('div'),
        ccInputEl: mk('input'),
        bccWrapEl: mk('div'),
        bccInputEl: mk('input'),
        subjectInputEl: mk('input'),
        modeToggleBtnEl: modeBtn,
        formatBarEl: mk('div'),
        plainTextareaEl: plainEl,
        htmlEditorEl: htmlEl,
        dropzoneEl: mk('div'),
        fileInputEl: mk('input'),
        attachmentsEl: mk('div'),
        readReceiptEl: mk('input'),
        scheduleInputEl: mk('input'),
        autosaveStatusEl: mk('span'),
        correspondentDatalistEl: mk('datalist'),
        saveDraftBtnEl: mk('button'),
        discardBtnEl: mk('button'),
        sendBtnEl: mk('button'),
        closeBtnEl: mk('button'),
        outboxModalEl: mk('div'),
        outboxListEl: mk('div'),
        outboxFlushBtnEl: mk('button'),
        outboxCloseBtnEl: mk('button'),
        micBtnEl: micBtn,
        dictationBarEl: barEl,
        dictationLabelEl: mk('span'),
        dictationStopBtnEl: mk('button'),
        dictationErrorEl: errEl,
        dictationErrorTextEl: mk('span'),
        dictationErrorDismissBtnEl: mk('button'),
        dictation: {
          toggle: () => Promise.resolve({ ok: true }),
          stop: () => Promise.resolve({ ok: true }),
          cancel: () => Promise.resolve({ ok: true }),
          onEvent: (fn) => { emitDictation = fn; return () => {}; },
        },
        callBackend: async () => ({}),
        callbacks: {},
      });

      composer.open({ accounts: [{ id: 'a1', email: 'me@example.com' }], identitiesByAccount: { a1: [] } }, { mode: 'new' });
      modeBtn.click(); // switch to Rich HTML mode

      // Populate rich HTML DOM: <p><strong>Important</strong> <a href="https://example.com">link</a></p>
      htmlEl.replaceChildren();
      const pEl = mk('p');
      const strongEl = mk('strong');
      strongEl.appendChild(doc.createTextNode('Important'));
      const linkEl = mk('a');
      linkEl.setAttribute('href', 'https://example.com');
      linkEl.appendChild(doc.createTextNode('link'));
      pEl.appendChild(strongEl);
      pEl.appendChild(doc.createTextNode(' '));
      pEl.appendChild(linkEl);
      htmlEl.appendChild(pEl);

      // Simulate desktop selection staying at the original caret while clicking the mic button
      const staleSelectionRange = doc.createRange();
      staleSelectionRange.setStartAfter(linkEl);
      staleSelectionRange.collapse(true);
      globalThis.window.getSelection = () => ({ rangeCount: 1, getRangeAt: () => staleSelectionRange });

      // Turn 1: appends text node inside <p> without destroying <strong> or <a>
      micBtn.click();
      emitDictation({ phase: 'listening' });
      emitDictation({ phase: 'idle', words: 'dictated note' });

      // Turn 2: preserves post-insertion dictationHtmlRange instead of reverting to staleSelectionRange
      micBtn.click();
      emitDictation({ phase: 'listening' });
      emitDictation({ phase: 'idle', words: 'second part' });

      assert.equal(pEl.childNodes[0], strongEl, 'existing <strong> element is preserved');
      assert.equal(pEl.childNodes[2], linkEl, 'existing <a href> element is preserved');
      assert.equal(linkEl.getAttribute('href'), 'https://example.com');
      assert.equal(htmlEl.textContent, 'Important link dictated note second part');
      composer.close();
    } finally {
      globalThis.window = prevWin;
      globalThis.document = prevDoc;
    }
  });
});
