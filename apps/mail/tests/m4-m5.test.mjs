import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';

import {
  DEFAULT_PULL_REFRESH_THRESHOLD_PX,
  DEFAULT_SWIPE_THRESHOLD_PX,
  MIN_TOUCH_TARGET_PX,
  PHONE_BREAKPOINT_PX,
  computeOfflineIndicator,
  createNotificationQuickActionHandler,
  createPhoneController,
  createPhoneNavStack,
  createPullToRefreshController,
  createSwipeGestureController,
  isPhoneViewport,
  isWithinQuietHours,
} from '../ui/components/phone-controller.mjs';

import {
  STANDING_CLASS_SEND_MESSAGE,
  createStandingRulesEngine,
  evaluateAccountSendPermission,
  mail_send_permission_status,
  matchesStandingRule,
} from '../runtime/standing-rules.mjs';

import {
  buildTriageDrawerModel,
  createTriageDrawerView,
  renderTriageDrawerHtml,
} from '../ui/components/triage-drawer.mjs';

describe('M4 Phone Navigation Stack (< 768px)', () => {
  it('detects phone viewport breakpoint and drives drawer -> list -> reader -> composer transitions', () => {
    assert.equal(PHONE_BREAKPOINT_PX, 768);
    assert.equal(MIN_TOUCH_TARGET_PX, 44);
    assert.equal(isPhoneViewport(390), true);
    assert.equal(isPhoneViewport(767), true);
    assert.equal(isPhoneViewport(768), false);
    assert.equal(isPhoneViewport(1280), false);

    const history = [];
    const nav = createPhoneNavStack({
      viewportWidth: 390,
      onChange: (snap) => history.push(snap.pane),
    });

    assert.equal(nav.getState().pane, 'list');
    assert.equal(nav.getState().showFab, true);
    assert.equal(nav.getState().canGoBack, false);

    // Open drawer -> return to list
    let s = nav.openDrawer();
    assert.equal(s.pane, 'drawer');
    assert.equal(s.showFab, false);
    assert.equal(s.canGoBack, true);

    s = nav.closeDrawer();
    assert.equal(s.pane, 'list');
    assert.equal(s.showFab, true);

    // Open reader -> push composer (reply) -> pop back to reader -> pop back to list
    s = nav.openReader({ id: 'msg-101', threadId: 'thr-10', accountId: 'acc-work' });
    assert.equal(s.pane, 'reader');
    assert.equal(s.params.messageId, 'msg-101');
    assert.equal(s.showFab, false);

    s = nav.openComposer({ mode: 'reply', replyToMessageId: 'msg-101', accountId: 'acc-work' });
    assert.equal(s.pane, 'composer');
    assert.equal(s.params.replyToMessageId, 'msg-101');
    assert.equal(s.depth, 3);

    s = nav.pop();
    assert.equal(s.pane, 'reader');
    assert.equal(s.params.messageId, 'msg-101');

    s = nav.pop();
    assert.equal(s.pane, 'list');
    assert.equal(s.canGoBack, false);

    // Popping at root is a safe no-op
    assert.equal(nav.pop().pane, 'list');
    assert.deepEqual(history, ['drawer', 'list', 'reader', 'composer', 'reader', 'list']);

    // Switching to desktop viewport hides phone FAB
    const desk = nav.setViewportWidth(1024);
    assert.equal(desk.isPhone, false);
    assert.equal(desk.showFab, false);

    assert.throws(() => nav.push('nonexistent'), /Invalid phone pane/);
  });

  it('includes < 768px single-pane stack and >= 44px touch targets in phone.css', () => {
    const cssPath = new URL('../ui/phone.css', import.meta.url);
    const css = fs.readFileSync(cssPath, 'utf8');
    assert.match(css, /@media\s*\(max-width:\s*767px\)/);
    assert.match(css, /min-height:\s*44px/);
    assert.match(css, /min-width:\s*44px/);
    assert.match(css, /data-mobile-pane="drawer"/);
    assert.match(css, /data-mobile-pane="list"/);
    assert.match(css, /data-mobile-pane="reader"/);
    assert.match(css, /data-mobile-pane="composer"/);
    assert.match(css, /\.phone-compose-fab/);
    assert.match(css, /\.ptr-indicator/);
    assert.match(css, /\.swipe-track/);
  });
});

describe('M4 Swipe Gesture Recognizer & Preference Dispatch', () => {
  it('respects threshold, locks out vertical scrolling, and dispatches configured left/right preferences', async () => {
    const calls = [];
    const callBackend = async (method, input) => {
      calls.push({ method, input });
      return { ok: true, undoToken: `undo_${method}_${input.messageIds[0]}` };
    };

    const prefs = { swipeLeft: 'archive', swipeRight: 'toggle_read' };
    const swipe = createSwipeGestureController({
      getPreferences: () => prefs,
      thresholdPx: DEFAULT_SWIPE_THRESHOLD_PX,
      callBackend,
    });

    const msg = { id: 'msg-42', unread: true, starred: false };

    // 1. Sub-threshold horizontal drag cancels cleanly without calling backend
    swipe.onStart({ x: 200, y: 100, message: msg });
    const mid = swipe.onMove({ x: 160, y: 102 });
    assert.equal(mid.direction, 'left');
    assert.equal(mid.action, 'archive');
    assert.equal(mid.armed, false);
    const shortRes = await swipe.onEnd();
    assert.equal(shortRes.triggered, false);
    assert.equal(calls.length, 0);

    // 2. Vertical scroll dominates past slop -> locked out, never triggers swipe
    swipe.onStart({ x: 200, y: 100, message: msg });
    const vert = swipe.onMove({ x: 196, y: 130 });
    assert.equal(vert.lockedVertical, true);
    const vertMove = swipe.onMove({ x: 80, y: 145 });
    assert.equal(vertMove.lockedVertical, true);
    assert.equal(vertMove.armed, false);
    const vertEnd = await swipe.onEnd();
    assert.equal(vertEnd.triggered, false);
    assert.equal(calls.length, 0);

    // 3. Swipe left past threshold -> mail_archive + undoToken
    swipe.onStart({ x: 250, y: 100, message: msg });
    const leftArmed = swipe.onMove({ x: 150, y: 104 });
    assert.equal(leftArmed.armed, true);
    assert.equal(leftArmed.action, 'archive');
    const leftRes = await swipe.onEnd();
    assert.equal(leftRes.triggered, true);
    assert.equal(leftRes.action, 'archive');
    assert.equal(leftRes.undoToken, 'undo_mail_archive_msg-42');
    assert.deepEqual(calls[0], { method: 'mail_archive', input: { messageIds: ['msg-42'] } });

    // 4. Swipe right past threshold -> toggle_read (unread: true => read: true)
    swipe.onStart({ x: 50, y: 100, message: msg });
    const rightArmed = swipe.onMove({ x: 140, y: 101 });
    assert.equal(rightArmed.armed, true);
    assert.equal(rightArmed.action, 'toggle_read');
    const rightRes = await swipe.onEnd();
    assert.equal(rightRes.triggered, true);
    assert.deepEqual(calls[1], { method: 'mail_flag', input: { messageIds: ['msg-42'], read: true } });

    // 5. Reconfigure preferences to delete / toggle_star / none
    prefs.swipeLeft = 'delete';
    prefs.swipeRight = 'toggle_star';
    swipe.onStart({ x: 250, y: 100, message: msg });
    const delRes = await swipe.onEnd({ x: 140, y: 100 });
    assert.equal(delRes.action, 'delete');
    assert.deepEqual(calls[2], { method: 'mail_delete', input: { messageIds: ['msg-42'] } });

    swipe.onStart({ x: 50, y: 100, message: msg });
    const starRes = await swipe.onEnd({ x: 150, y: 100 });
    assert.equal(starRes.action, 'toggle_star');
    assert.deepEqual(calls[3], { method: 'mail_flag', input: { messageIds: ['msg-42'], starred: true } });

    prefs.swipeLeft = 'none';
    swipe.onStart({ x: 250, y: 100, message: msg });
    const noneRes = await swipe.onEnd({ x: 100, y: 100 });
    assert.equal(noneRes.triggered, false);
    assert.equal(noneRes.action, 'none');
    assert.equal(calls.length, 4);
  });
});

describe('M4 Pull-to-Refresh, Offline Indicator & Notification Quick Actions', () => {
  it('triggers mail_sync on pull-to-refresh only from scrollTop === 0', async () => {
    let syncCount = 0;
    const ptr = createPullToRefreshController({
      thresholdPx: DEFAULT_PULL_REFRESH_THRESHOLD_PX,
      onRefresh: async () => {
        syncCount += 1;
        return { synced: true };
      },
    });

    // Scrolled down -> does not arm
    assert.equal(ptr.onStart({ y: 50, scrollTop: 120 }).state, 'idle');
    assert.equal((await ptr.onEnd()).triggered, false);
    assert.equal(syncCount, 0);

    // At top, pull past threshold (rawDy * 0.65 >= 64 => rawDy >= 100)
    ptr.onStart({ y: 20, scrollTop: 0 });
    const pulled = ptr.onMove({ y: 140, scrollTop: 0 });
    assert.equal(pulled.ready, true);
    assert.equal(pulled.state, 'ready');
    const res = await ptr.onEnd();
    assert.equal(res.triggered, true);
    assert.equal(syncCount, 1);
  });

  it('computes offline compose queue indicator and quiet hours accurately', () => {
    const off = computeOfflineIndicator({
      offline: true,
      outboxPending: [{ id: 'o1', status: 'queued' }, { id: 'o2', status: 'queued' }],
      pendingOpsCount: 3,
    });
    assert.equal(off.visible, true);
    assert.equal(off.status, 'offline');
    assert.equal(off.queuedCount, 2);
    assert.equal(off.badgeText, 'Offline · 2 queued');
    assert.match(off.bannerText, /2 queued to send, 3 actions pending/);

    const attn = computeOfflineIndicator({
      offline: false,
      outboxPending: [{ id: 'o3', status: 'paused_rebind' }],
    });
    assert.equal(attn.status, 'attention');
    assert.equal(attn.tone, 'danger');

    const clean = computeOfflineIndicator({ offline: false, outboxPending: [], pendingOpsCount: 0 });
    assert.equal(clean.visible, false);
    assert.equal(clean.status, 'synced');

    // Overnight quiet hours 22:00 - 07:00
    const qh = { enabled: true, startHour: 22, startMinute: 0, endHour: 7, endMinute: 0 };
    assert.equal(isWithinQuietHours(new Date(2026, 11, 3, 23, 30), qh), true);
    assert.equal(isWithinQuietHours(new Date(2026, 11, 3, 6, 45), qh), true);
    assert.equal(isWithinQuietHours(new Date(2026, 11, 3, 12, 0), qh), false);
  });

  it('handles Notification Center quick actions (archive, mark_read, reply deep-link)', async () => {
    const calls = [];
    const openedComposer = [];
    const controller = createPhoneController({
      viewportWidth: 390,
      callBackend: async (method, input) => {
        calls.push({ method, input });
        return { ok: true, undoToken: `tok_${method}` };
      },
      onOpenComposer: (params) => openedComposer.push(params),
    });

    // Archive quick action
    const arch = await controller.handleNotificationAction({
      action: 'archive',
      messageId: 'msg-notif-1',
    });
    assert.equal(arch.action, 'archive');
    assert.equal(arch.undoToken, 'tok_mail_archive');
    assert.deepEqual(calls[0], { method: 'mail_archive', input: { messageIds: ['msg-notif-1'] } });

    // Mark read quick action
    const read = await controller.handleNotificationAction({
      action: 'mark_read',
      messageId: 'msg-notif-2',
    });
    assert.equal(read.action, 'mark_read');
    assert.deepEqual(calls[1], { method: 'mail_flag', input: { messageIds: ['msg-notif-2'], read: true } });

    // Reply quick action deep-links into phone composer with replyToMessageId
    const rep = await controller.handleNotificationAction({
      action: 'reply',
      messageId: 'msg-notif-3',
      accountId: 'acc-personal',
      threadId: 'thr-99',
    });
    assert.equal(rep.action, 'reply');
    assert.equal(rep.pane, 'composer');
    assert.equal(rep.replyToMessageId, 'msg-notif-3');
    assert.equal(controller.nav.getState().pane, 'composer');
    assert.equal(controller.nav.getState().params.replyToMessageId, 'msg-notif-3');
    assert.equal(openedComposer.length, 1);
    assert.equal(openedComposer[0].mode, 'reply');
    assert.equal(openedComposer[0].replyToMessageId, 'msg-notif-3');

    const badHandler = createNotificationQuickActionHandler({ callBackend: async () => ({}) });
    await assert.rejects(() => badHandler({ action: 'unknown', messageId: 'm1' }), /Unsupported/);
  });
});

describe('M5 Standing Rules SQLite Persistence, Matching, Execution & Undo (mail/M5-RULES)', () => {
  it('persists mail_rules & mail_agent_activity across SQLite close/reopen and executes receipts + draft-reply rules with Undo', async () => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), 'chariox-mail-m5-'));
    const dbPath = path.join(tmpDir, 'mail-rules.db');

    let clock = 1_765_000_000_000;
    const now = () => {
      clock += 1000;
      return clock;
    };

    const executedCalls = [];
    const undoneTokens = [];
    const makeExecutors = () => ({
      mail_label: async (input) => {
        executedCalls.push({ tool: 'mail_label', input });
        return { updated: 1, undoToken: `undo_lbl_${input.messageIds[0]}` };
      },
      mail_move: async (input) => {
        executedCalls.push({ tool: 'mail_move', input });
        return { moved: 1, undoToken: `undo_mov_${input.messageIds[0]}` };
      },
      mail_archive: async (input) => {
        executedCalls.push({ tool: 'mail_archive', input });
        return { moved: 1, undoToken: `undo_arc_${input.messageIds[0]}` };
      },
      mail_flag: async (input) => {
        executedCalls.push({ tool: 'mail_flag', input });
        return { updated: 1, undoToken: `undo_flg_${input.messageIds[0]}` };
      },
      mail_draft: async (input) => {
        executedCalls.push({ tool: 'mail_draft', input });
        return { draftId: `drf_${input.replyToMessageId}`, draftVersion: 1, undoToken: `undo_drf_${input.replyToMessageId}` };
      },
      mail_undo: async ({ undoToken }) => {
        undoneTokens.push(undoToken);
        return { undone: true };
      },
    });

    try {
      // --- Session 1: Save two standing rules ("File receipts" & "Draft replies to VIP") ---
      const engine1 = createStandingRulesEngine({ dbPath, executors: makeExecutors(), now });

      const savedReceipts = engine1.mail_rule_save({
        id: 'rule_receipts',
        name: 'File receipts',
        accountId: 'acc-work',
        enabled: true,
        match: {
          folder: 'INBOX',
          fromDomain: 'stripe.com',
          subjectContains: 'receipt',
          hasAttachment: true,
        },
        actions: [
          { type: 'label', add: ['Receipts', 'Finance'] },
          { type: 'move', targetFolder: 'Finance/Receipts' },
        ],
        createdBy: 'agent:triage',
      });
      assert.equal(savedReceipts.created, true);
      assert.equal(savedReceipts.rule.runCount, 0);

      const savedVip = engine1.mail_rule_save({
        id: 'rule_vip_reply',
        name: 'Draft replies to VIP',
        accountId: null, // global across accounts
        enabled: true,
        match: {
          fromContains: 'ceo@acme.test',
        },
        actions: [
          { type: 'flag', starred: true },
          {
            type: 'draft_reply',
            bodyTemplate: 'Hi {{from}}, got "{{subject}}" — reviewing shortly.',
          },
        ],
        createdBy: 'user',
      });
      assert.equal(savedVip.created, true);
      assert.equal(engine1.mail_rules_list().rules.length, 2);

      // Simulate kernel restart: close SQLite completely and reopen on the same dbPath
      engine1.close();

      // --- Session 2: Fresh engine after restart ---
      const engine2 = createStandingRulesEngine({ dbPath, executors: makeExecutors(), now });
      const loadedRules = engine2.mail_rules_list().rules;
      assert.equal(loadedRules.length, 2);
      assert.equal(loadedRules[0].name, 'File receipts');
      assert.equal(loadedRules[1].name, 'Draft replies to VIP');

      // 1. Incoming receipt email from billing.stripe.com (subdomain matches stripe.com)
      const receiptEvent = {
        occurrenceId: 'evt1.1765000001000.aaa',
        accountId: 'acc-work',
        folder: 'INBOX',
        messageId: 'msg-rcpt-1',
        threadId: 'thr-rcpt-1',
        from: 'Stripe Billing <receipts@billing.stripe.com>',
        fromDomain: 'billing.stripe.com',
        subject: 'Your Stripe Receipt #1042',
        hasAttachment: true,
      };
      const r1 = await engine2.evaluateMessage(receiptEvent);
      assert.deepEqual(r1.matchedRuleIds, ['rule_receipts']);
      assert.equal(r1.executedActions.length, 2);
      assert.equal(r1.errors.length, 0);
      assert.equal(executedCalls[0].tool, 'mail_label');
      assert.deepEqual(executedCalls[0].input.add, ['Receipts', 'Finance']);
      assert.equal(executedCalls[1].tool, 'mail_move');
      assert.equal(executedCalls[1].input.targetFolder, 'Finance/Receipts');

      // Replaying the exact same occurrenceId is idempotent (no double execution)
      const r1Replay = await engine2.evaluateMessage(receiptEvent);
      assert.deepEqual(r1Replay.matchedRuleIds, []);
      assert.equal(executedCalls.length, 2);

      // 2. Non-matching message (missing attachment) triggers 0 actions
      const nonMatch = await engine2.evaluateMessage({
        ...receiptEvent,
        occurrenceId: 'evt1.1765000002000.bbb',
        messageId: 'msg-rcpt-2',
        hasAttachment: false,
      });
      assert.deepEqual(nonMatch.matchedRuleIds, []);
      assert.equal(executedCalls.length, 2);

      // 3. Incoming VIP message triggers star + draft_reply
      const vipEvent = {
        occurrenceId: 'evt1.1765000003000.ccc',
        accountId: 'acc-personal',
        folder: 'INBOX',
        messageId: 'msg-vip-1',
        threadId: 'thr-vip-1',
        from: 'Alex CEO <ceo@acme.test>',
        fromDomain: 'acme.test',
        subject: 'Q4 Launch Plan',
        hasAttachment: false,
      };
      const r2 = await engine2.evaluateMessage(vipEvent);
      assert.deepEqual(r2.matchedRuleIds, ['rule_vip_reply']);
      assert.equal(r2.executedActions.length, 2);
      const draftCall = executedCalls.find((c) => c.tool === 'mail_draft');
      assert.ok(draftCall);
      assert.deepEqual(draftCall.input.to, ['ceo@acme.test']);
      assert.equal(draftCall.input.subject, 'Re: Q4 Launch Plan');
      assert.match(draftCall.input.textBody, /Q4 Launch Plan/);
      assert.equal(draftCall.input.replyToMessageId, 'msg-vip-1');

      // Verify runCount & lastRunAtMs persisted and activity log recorded all 4 actions with undoTokens
      const afterRules = engine2.mail_rules_list().rules;
      assert.equal(afterRules.find((r) => r.id === 'rule_receipts').runCount, 1);
      assert.ok(afterRules.find((r) => r.id === 'rule_receipts').lastRunAtMs > 0);
      assert.equal(afterRules.find((r) => r.id === 'rule_vip_reply').runCount, 1);

      const log = engine2.mail_activity_log({ limit: 20 });
      assert.equal(log.total, 4);
      assert.deepEqual(
        log.entries.map((e) => e.actionType).sort(),
        ['draft_reply', 'flag', 'label', 'move'],
      );
      const moveEntry = log.entries.find((e) => e.actionType === 'move');
      assert.equal(moveEntry.undoToken, 'undo_mov_msg-rcpt-1');
      assert.equal(moveEntry.undoneAtMs, null);

      // Undo the move action and verify it persists across yet another reopen
      const undoRes = await engine2.undoActivity({ undoToken: moveEntry.undoToken });
      assert.equal(undoRes.undone, true);
      assert.deepEqual(undoneTokens, ['undo_mov_msg-rcpt-1']);

      engine2.close();

      // --- Session 3: Verify undone state and rule delete survive reopen ---
      const engine3 = createStandingRulesEngine({ dbPath, executors: makeExecutors(), now });
      const logAfterReopen = engine3.mail_activity_log({ limit: 20 });
      const persistedMove = logAfterReopen.entries.find((e) => e.undoToken === 'undo_mov_msg-rcpt-1');
      assert.ok(persistedMove.undoneAtMs > 0);
      assert.equal(engine3.mail_activity_log({ includeUndone: false }).total, 3);

      const delRes = engine3.mail_rule_delete({ id: 'rule_receipts' });
      assert.equal(delRes.deleted, true);
      assert.equal(engine3.mail_rules_list().rules.length, 1);

      // Matcher ignores disabled rules
      const disabledRule = { ...afterRules[1], enabled: false };
      assert.equal(matchesStandingRule(disabledRule, vipEvent), false);

      engine3.close();
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });
});

describe('M5 Per-Account StandingClass::SendMessage Status (mail/M5-SEND-PERM)', () => {
  it('summarizes confirmation_required, standing_granted, rebind_invalidated, and /sudo modes', () => {
    const accounts = [
      { id: 'acc-work', email: 'work@acme.test', displayName: 'Work', vaultBindingId: 'vb-work-1' },
      { id: 'acc-auto', email: 'auto@acme.test', displayName: 'Auto', vaultBindingId: 'vb-auto-2' },
      { id: 'acc-rebound', email: 'old@acme.test', displayName: 'Rebound', vaultBindingId: 'vb-new-9' },
    ];
    const nowMs = 1_765_000_000_000;
    const grants = [
      {
        id: 'gr-1',
        class: STANDING_CLASS_SEND_MESSAGE,
        account: 'acc-auto',
        vaultBindingId: 'vb-auto-2',
        expiresAtMs: nowMs + 86_400_000,
        useCount: 3,
      },
      {
        id: 'gr-stale',
        class: STANDING_CLASS_SEND_MESSAGE,
        account: 'acc-rebound',
        vaultBindingId: 'vb-old-1', // mismatched vault binding -> invalidated
        expiresAtMs: nowMs + 86_400_000,
      },
    ];

    const summary = mail_send_permission_status({ accounts, grants, sudoActive: false, nowMs });
    assert.equal(summary.standingClass, 'send_message');
    assert.equal(summary.accounts.length, 3);

    const work = summary.accounts.find((a) => a.accountId === 'acc-work');
    assert.equal(work.mode, 'confirmation_required');
    assert.equal(work.canSendAutonomously, false);
    assert.equal(work.requiresConfirmationCard, true);
    assert.match(work.commands.grant, /\/app standing grant com\.chariox\.mail send_message --account acc-work/);

    const auto = summary.accounts.find((a) => a.accountId === 'acc-auto');
    assert.equal(auto.mode, 'standing_granted');
    assert.equal(auto.canSendAutonomously, true);
    assert.equal(auto.requiresConfirmationCard, false);
    assert.match(auto.commands.revoke, /\/app standing revoke com\.chariox\.mail send_message --account acc-auto/);

    const rebound = summary.accounts.find((a) => a.accountId === 'acc-rebound');
    assert.equal(rebound.mode, 'rebind_invalidated');
    assert.equal(rebound.canSendAutonomously, false);

    // Under live /sudo task, confirmation_required upgrades to sudo_active (APP-CONFIRM-01)
    const workSudo = evaluateAccountSendPermission({
      account: accounts[0],
      grants,
      sudoActive: true,
      nowMs,
    });
    assert.equal(workSudo.mode, 'sudo_active');
    assert.equal(workSudo.canSendAutonomously, true);
    assert.equal(workSudo.sudoActive, true);
  });
});

describe('M5 Collapsible Triage & Agent Activity Drawer UI', () => {
  it('renders agent activity with one-click Undo, standing rule toggle/delete, and send permission badges', async () => {
    const backendCalls = [];
    const drawer = createTriageDrawerView({
      initialOpen: true,
      callBackend: async (method, input) => {
        backendCalls.push({ method, input });
        if (method === 'mail_rule_save') return { rule: input };
        return { ok: true };
      },
    });

    const sendPerms = mail_send_permission_status({
      accounts: [
        { id: 'acc-1', email: 'a@example.com', displayName: 'Work', vaultBindingId: 'vb1' },
        { id: 'acc-2', email: 'b@example.com', displayName: 'Personal', vaultBindingId: 'vb2' },
      ],
      grants: [
        { id: 'g1', class: 'send_message', account: 'acc-1', vaultBindingId: 'vb1' },
      ],
    }).accounts;

    const { model, html } = drawer.setData({
      activity: [
        {
          id: 'act-1',
          accountId: 'acc-1',
          actionType: 'label',
          actor: 'rule:File receipts',
          summary: 'Labeled "Stripe Receipt" (+Receipts)',
          undoToken: 'undo_tok_1',
          undoneAtMs: null,
          createdAtMs: 1000,
        },
        {
          id: 'act-2',
          accountId: 'acc-1',
          actionType: 'draft_reply',
          actor: 'rule:Draft replies to VIP',
          summary: 'Drafted reply to ceo@acme.test',
          details: { draftId: 'drf-99' },
          undoToken: 'undo_tok_2',
          undoneAtMs: null,
          createdAtMs: 2000,
        },
        {
          id: 'act-3',
          accountId: 'acc-1',
          actionType: 'send',
          actor: 'agent:triage',
          summary: 'Sent reply under standing send permission',
          undoToken: null,
          undoneAtMs: null,
          createdAtMs: 3000,
        },
      ],
      rules: [
        {
          id: 'r1',
          name: 'File receipts',
          accountId: 'acc-1',
          enabled: true,
          match: { fromDomain: 'stripe.com', subjectContains: 'receipt' },
          actions: [{ type: 'label', add: ['Receipts'] }, { type: 'archive' }],
          runCount: 4,
        },
      ],
      sendPermissions: sendPerms,
    });

    assert.equal(model.open, true);
    assert.equal(model.counts.activity, 3);
    assert.equal(model.counts.undoable, 2);
    assert.equal(model.counts.activeRules, 1);
    assert.equal(model.counts.autonomousAccounts, 1);

    // HTML includes activity items, Undo button tokens, Open draft button, rule controls, and permission badges
    assert.match(html, /data-undo-token="undo_tok_1"/);
    assert.match(html, /data-draft-id="drf-99"/);
    assert.match(html, /Autonomous send/);
    assert.match(html, /Drafts only/);
    assert.match(html, /File receipts/);
    assert.match(html, /data-triage-action="toggle_rule"/);
    assert.match(html, /data-triage-action="delete_rule"/);

    // Pure HTML builder escapes XSS cleanly
    const xssModel = buildTriageDrawerModel({
      open: true,
      activity: [
        {
          id: 'act-x',
          accountId: 'acc-1',
          actionType: 'move',
          actor: '<script>evil()</script>',
          summary: 'Moved "<b>Hi</b>"',
          undoToken: 'u1',
        },
      ],
    });
    const xssHtml = renderTriageDrawerHtml(xssModel);
    assert.ok(!xssHtml.includes('<script>'));
    assert.ok(xssHtml.includes('&lt;script&gt;evil()&lt;/script&gt;'));

    // One-click Undo dispatches mail_undo and flips entry to undone
    await drawer.handleActionEvent({ action: 'undo', undoToken: 'undo_tok_1' });
    assert.deepEqual(backendCalls[0], { method: 'mail_undo', input: { undoToken: 'undo_tok_1' } });
    assert.equal(drawer.getModel().counts.undoable, 1);
    assert.equal(drawer.getModel().activityItems[0].isUndone, true);

    // Toggle rule disable dispatches mail_rule_save
    await drawer.handleActionEvent({ action: 'toggle_rule', ruleId: 'r1', nextEnabled: 'false' });
    assert.equal(backendCalls[1].method, 'mail_rule_save');
    assert.equal(backendCalls[1].input.enabled, false);
    assert.equal(drawer.getModel().counts.activeRules, 0);

    // Delete rule dispatches mail_rule_delete and removes from drawer
    await drawer.handleActionEvent({ action: 'delete_rule', ruleId: 'r1' });
    assert.deepEqual(backendCalls[2], { method: 'mail_rule_delete', input: { id: 'r1' } });
    assert.equal(drawer.getModel().counts.rules, 0);

    // Collapse drawer
    drawer.toggleOpen();
    assert.equal(drawer.getModel().open, false);
  });
});
