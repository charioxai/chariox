import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, it } from 'node:test';
import { MailDatabase } from '../runtime/db.mjs';
import { MailActions } from '../runtime/actions.mjs';
import { MailSyncEngine } from '../runtime/sync-engine.mjs';
import {
  createStandingRulesEngine,
  evaluateAccountSendPermission,
  mail_send_permission_status,
  normalizeStandingRuleInput,
} from '../runtime/standing-rules.mjs';
import { createTriageDrawerView, describeRuleMatch, renderTriageDrawerHtml } from '../ui/components/triage-drawer.mjs';

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

describe('M5 Standing Rules schema parity, sync-engine idempotency, real Undo & triage drawer', () => {
  it('enforces unified match keys, implements toContains/hasAttachments, and rejects empty or unknown match keys', () => {
    assert.throws(
      () =>
        normalizeStandingRuleInput({
          name: 'Empty match',
          match: {},
          actions: [{ type: 'archive' }],
        }),
      (err) => err.code === 'INVALID_RULE_MATCH',
    );
    assert.throws(
      () =>
        normalizeStandingRuleInput({
          name: 'Unknown key',
          match: { bogusField: 'x' },
          actions: [{ type: 'archive' }],
        }),
      (err) => err.code === 'INVALID_RULE_MATCH',
    );

    const valid = normalizeStandingRuleInput({
      name: 'Billing PDFs',
      match: { toContains: 'billing@', hasAttachments: true },
      actions: [{ type: 'label', label: 'Billing' }],
    });
    assert.equal(valid.match.toContains, 'billing@');
    assert.equal(valid.match.hasAttachments, true);
    assert.deepEqual(valid.actions[0].add, ['Billing']);

    const explicitAll = normalizeStandingRuleInput({
      name: 'Match All Explicit',
      match: { matchAll: true },
      actions: [{ type: 'flag', starred: true }],
    });
    assert.equal(explicitAll.match.matchAll, true);
  });

  it('runs rules through MailSyncEngine even with notifyEnabled=false, deduplicates by occurrenceId, and supports real label & draft_reply Undo', async () => {
    const dir = makeTempDir('chariox-mail-m5-sync-');
    try {
      const db = new MailDatabase(dir);
      const actions = new MailActions({ db });
      const rulesEngine = createStandingRulesEngine({
        db: db.db,
        listAccounts: () => db.listAccounts(),
        executors: {
          mail_label: (inp) => actions.mailLabel(inp),
          mail_move: (inp) => actions.mailMove(inp),
          mail_archive: (inp) => actions.mailArchive(inp),
          mail_flag: (inp) => actions.mailFlag(inp),
          mail_draft: (inp) => actions.mailDraft(inp),
        },
      });
      const sync = new MailSyncEngine({
        db,
        events: null, // Notifications disabled / absent
        onMailReceived: (ev) => rulesEngine.evaluateMessage(ev),
      });

      db.upsertAccount({
        id: 'acct-work',
        email: 'owner@work.test',
        displayName: 'Owner',
        authKind: 'app_password',
        vaultAccountLabel: 'work',
        vaultBindingId: 'vb-work-1',
        imap: { host: 'imap.work.test', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.work.test', port: 465, tls: true, starttls: false },
      });
      db.upsertFolder({
        id: 'acct-work::INBOX',
        accountId: 'acct-work',
        path: 'INBOX',
        specialUse: 'inbox',
        notifyEnabled: false, // Notifications muted on folder -> standing rules MUST still run!
      });
      const folder = { id: 'acct-work::INBOX', path: 'INBOX', notifyEnabled: false };
      const account = db.getAccount('acct-work');

      const { rule } = rulesEngine.mail_rule_save({
        name: 'Billing triage',
        accountId: 'acct-work',
        match: { toContains: 'billing@work.test', hasAttachments: true },
        actions: [
          { type: 'label', label: 'Billing' },
          { type: 'draft_reply', bodyTemplate: 'Received invoice: {{subject}}' },
        ],
      });

      const occId = 'evt1.1700000000000.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
      db.upsertMessage(
        {
          id: 'msg-bill-1',
          occurrenceId: occId,
          accountId: 'acct-work',
          vaultBindingId: 'vb-work-1',
          folderId: 'acct-work::INBOX',
          uid: 42,
          messageId: '<bill-1@vendor.test>',
          threadId: 'thr-bill-1',
          subject: 'Invoice #42',
          from: { name: 'Vendor', address: 'ar@vendor.test' },
          to: [{ name: 'Billing', address: 'billing@work.test' }],
          dateMs: 1700000000000,
          arrivalMs: 1700000000000,
          snippet: 'Invoice attached',
          flags: [],
          labels: [],
          hasAttachments: true,
        },
        { textBody: 'See attached invoice.', htmlBody: '' },
      );

      const parsed = {
        subject: 'Invoice #42',
        from: { name: 'Vendor', address: 'ar@vendor.test' },
        to: [{ name: 'Billing', address: 'billing@work.test' }],
        snippet: 'Invoice attached',
        dateMs: 1700000000000,
        attachments: [{ filename: 'inv.pdf', isInline: false }],
      };

      // Deliver twice with same occurrenceId -> second call must be deduplicated cleanly!
      await sync.emitMailReceived(account, folder, {
        id: 'msg-bill-1',
        occurrenceId: occId,
        occurredAtMs: 1700000000000,
        threadId: 'thr-bill-1',
        parsed,
      });
      await sync.emitMailReceived(account, folder, {
        id: 'msg-bill-1',
        occurrenceId: occId,
        occurredAtMs: 1700000000000,
        threadId: 'thr-bill-1',
        parsed,
      });

      // Messages synced in Sent or [Gmail]/All Mail must NOT trigger rules without explicit match.folder
      const sentFolder = { id: 'acct-work::Sent', path: 'Sent', specialUse: 'sent', notifyEnabled: false };
      const allMailFolder = { id: 'acct-work::[Gmail]/All Mail', path: '[Gmail]/All Mail', specialUse: 'all', notifyEnabled: false };
      await sync.emitMailReceived(account, sentFolder, {
        id: 'msg-sent-copy',
        occurrenceId: 'evt1.1700000000001.bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
        occurredAtMs: 1700000000001,
        threadId: 'thr-bill-1',
        parsed,
      });
      await sync.emitMailReceived(account, allMailFolder, {
        id: 'msg-allmail-copy',
        occurrenceId: 'evt1.1700000000002.cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc',
        occurredAtMs: 1700000000002,
        threadId: 'thr-bill-1',
        parsed,
      });
      assert.equal(
        rulesEngine.mail_rules_list({ accountId: 'acct-work' }).rules[0].runCount,
        1,
        'rules without explicit folder must skip Sent and All Mail',
      );

      // Rule ran exactly ONCE despite duplicate event and notifyEnabled=false
      const rulesAfter = rulesEngine.mail_rules_list({ accountId: 'acct-work' }).rules;
      assert.equal(rulesAfter[0].runCount, 1);
      assert.deepEqual(db.getMessageById('msg-bill-1').labels, ['Billing']);

      // Re-upserting same (folder_id, uid) with empty IMAP labels preserves local labels,
      // and mailLabel on a missing message never emits a dangling undoToken.
      const preservedId = db.upsertMessage({
        id: 'msg-different-id',
        occurrenceId: occId,
        accountId: 'acct-work',
        folderId: 'acct-work::INBOX',
        uid: 42,
        threadId: 'thr-bill-1',
        subject: 'Invoice #42',
        from: { name: 'Vendor', address: 'ar@vendor.test' },
        to: [{ name: 'Billing', address: 'billing@work.test' }],
        flags: [],
        labels: [],
      });
      assert.equal(preservedId.id, 'msg-bill-1');
      assert.equal(preservedId.inserted, false);
      assert.deepEqual(db.getMessageById('msg-bill-1').labels, ['Billing']);
      assert.equal(actions.mailLabel({ messageIds: ['msg-nonexistent'], add: ['X'] }).undoToken, null);

      const activity = rulesEngine.mail_activity_log({ accountId: 'acct-work' }).entries;
      assert.equal(activity.length, 2);
      assert.equal(activity[0].occurrenceId, occId);

      // Real Undo on label action restores empty labels AND persists undoneAtMs in SQLite
      const labelEntry = activity.find((a) => a.actionType === 'label');
      const labelUndo = actions.mailUndo({ undoToken: labelEntry.undoToken });
      assert.equal(labelUndo.undone, true);
      assert.deepEqual(db.getMessageById('msg-bill-1').labels, []);

      // Real Undo on draft_reply deletes the drafted reply AND persists undoneAtMs in SQLite
      const draftEntry = activity.find((a) => a.actionType === 'draft_reply');
      assert.ok(db.getDraft(draftEntry.details.draftId));
      const draftUndo = actions.mailUndo({ undoToken: draftEntry.undoToken });
      assert.equal(draftUndo.undone, true);
      assert.equal(db.getDraft(draftEntry.details.draftId), null);

      // Persisted undoneAtMs survives fresh activity log query
      const activityAfterUndo = rulesEngine.mail_activity_log({ accountId: 'acct-work' }).entries;
      assert.ok(activityAfterUndo.every((a) => a.undoneAtMs != null));

      // mail_rule_delete works with canonical schema key `{ ruleId }`
      const delRes = rulesEngine.mail_rule_delete({ ruleId: rule.id });
      assert.equal(delRes.deleted, true);
      assert.equal(delRes.ruleId, rule.id);
      assert.equal(rulesEngine.mail_rules_list({ accountId: 'acct-work' }).rules.length, 0);

      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('evaluates advisory send permission with wildcard grant, rebind invalidation, and omitted accountId', () => {
    const accounts = [
      { id: 'acc-1', email: 'a@test', vaultBindingId: 'vb-1' },
      { id: 'acc-2', email: 'b@test', vaultBindingId: 'vb-2' },
    ];
    const wildcard = mail_send_permission_status({
      accounts,
      standingGrants: [{ id: 'st-1', class: 'send_message', account: '*' }],
    });
    assert.equal(wildcard.authority, 'advisory_summary');
    assert.equal(wildcard.enforcedBy, 'kernel');
    assert.equal(wildcard.accounts.length, 2);
    assert.ok(wildcard.accounts.every((a) => a.mode === 'standing_granted' && a.canSendAutonomously));

    const rebound = evaluateAccountSendPermission({
      account: { id: 'acc-1', email: 'a@test', vaultBindingId: 'vb-new' },
      grants: [{ id: 'st-old', class: 'send_message', account: 'acc-1', vaultBindingId: 'vb-old' }],
    });
    assert.equal(rebound.mode, 'rebind_invalidated');
    assert.equal(rebound.canSendAutonomously, false);
  });

  it('row 1327: standing send_message grant keyed on vaultAccountLabel matches UI-registered accounts', () => {
    const account = {
      id: 'acc-alice-example-com',
      email: 'alice@example.com',
      vaultAccountLabel: 'alice',
      vaultBindingId: 'vb-alice',
    };
    const granted = evaluateAccountSendPermission({
      account,
      grants: [{ id: 'st-alice', class: 'send_message', account: 'alice', vaultBindingId: 'vb-alice' }],
    });
    assert.equal(granted.mode, 'standing_granted');
    assert.equal(granted.canSendAutonomously, true);
    assert.equal(granted.requiresConfirmationCard, false);
    assert.match(granted.commands.grant, /--account alice$/);
    assert.match(granted.commands.revoke, /--account alice$/);

    const status = mail_send_permission_status({
      accounts: [account],
      accountId: 'alice',
      standingGrants: [{ id: 'st-alice', class: 'send_message', account: 'alice', vaultBindingId: 'vb-alice' }],
    });
    assert.equal(status.accounts.length, 1);
    assert.equal(status.canSendAutonomously, true);
  });

  it('triage drawer sends strict schema-compliant payloads on Toggle, Delete, Refresh, and honors undone=false', async () => {
    const calls = [];
    const toasts = [];
    const drawer = createTriageDrawerView({
      callBackend: async (method, input) => {
        calls.push({ method, input });
        if (method === 'mail_rules_list') {
          return {
            rules: [
              {
                id: 'r-1',
                name: 'Receipts',
                accountId: 'acc-1',
                enabled: true,
                match: { fromContains: 'receipts@' },
                actions: [{ type: 'archive' }],
                runCount: 5,
                createdAtMs: 100,
                updatedAtMs: 200,
                createdBy: 'user',
                lastRunAtMs: 199,
              },
            ],
          };
        }
        if (method === 'mail_activity_log') return { entries: [{ id: 'a1', undoToken: 'tok-missing' }] };
        if (method === 'mail_send_permission_status') return { accounts: [{ accountId: 'acc-1', mode: 'confirmation_required' }] };
        if (method === 'mail_rule_save') return { rule: { ...input } };
        if (method === 'mail_rule_delete') return { deleted: true, ruleId: input.ruleId };
        if (method === 'mail_undo') return { undone: false };
        return {};
      },
      onToast: (msg) => toasts.push(msg),
    });

    await drawer.refresh();
    // Toggle sends ONLY schema-allowed keys (no runCount, createdAtMs, updatedAtMs, createdBy, lastRunAtMs)
    await drawer.handleToggleRule('r-1', false);
    const saveCall = calls.find((c) => c.method === 'mail_rule_save');
    assert.deepEqual(Object.keys(saveCall.input).sort(), ['accountId', 'actions', 'enabled', 'id', 'match', 'name']);
    assert.equal(saveCall.input.enabled, false);

    // Delete sends canonical `{ ruleId }`
    await drawer.handleDeleteRule('r-1');
    const delCall = calls.find((c) => c.method === 'mail_rule_delete');
    assert.deepEqual(delCall.input, { ruleId: 'r-1' });

    // Undo respects `{ undone: false }` and does not claim success
    const undoRes = await drawer.handleUndo('tok-missing');
    assert.equal(undoRes.undone, false);
    assert.ok(toasts.some((t) => /could not undo/i.test(t)));

    // describeRuleMatch renders toContains, hasAttachments, and matchAll accurately
    assert.equal(describeRuleMatch({ toContains: 'billing@' }), 'To contains "billing@"');
    assert.equal(
      describeRuleMatch({ toContains: 'billing@', hasAttachments: true }),
      'To contains "billing@" · Has attachments',
    );
    assert.equal(describeRuleMatch({ hasAttachments: false }), 'No attachments');
    assert.equal(describeRuleMatch({ matchAll: true }), 'All incoming messages');

    // When backend supplies no live kernel grant data, drawer shows Managed by kernel (not Drafts only)
    const dir = makeTempDir('chariox-mail-m5-perm-');
    try {
      const db = new MailDatabase(dir);
      db.upsertAccount({
        id: 'acc-1',
        email: 'a@test',
        displayName: 'Alice',
        authKind: 'app_password',
        vaultAccountLabel: 'a',
        vaultBindingId: 'vb-1',
        imap: { host: 'imap.t', port: 993, tls: true, starttls: false },
        smtp: { host: 'smtp.t', port: 465, tls: true, starttls: false },
      });
      const eng = createStandingRulesEngine({ db: db.db, listAccounts: () => db.listAccounts() });
      const unknownStatus = eng.mail_send_permission_status({});
      assert.equal(unknownStatus.grantDataAvailable, false);
      assert.equal(unknownStatus.accounts[0].mode, 'kernel_managed_unknown');
      const drawerNoGrants = createTriageDrawerView({
        callBackend: async (m) => {
          if (m === 'mail_rules_list') return { rules: [] };
          if (m === 'mail_activity_log') return { entries: [] };
          if (m === 'mail_send_permission_status') return unknownStatus;
          return {};
        },
      });
      await drawerNoGrants.refresh();
      const html = renderTriageDrawerHtml(drawerNoGrants.getModel());
      assert.match(html, /Managed by kernel/);
      assert.match(html, /\/app standing list com\.chariox\.mail/);
      assert.ok(!html.includes('Drafts only'), 'must not claim Drafts only when live grant data is unavailable');

      // Updating an agent-created rule without createdBy preserves createdBy='agent'
      const created = eng.mail_rule_save({
        id: 'r-agent',
        name: 'Agent rule',
        match: { subjectContains: 'alert' },
        actions: [{ type: 'archive' }],
        createdBy: 'agent',
      });
      assert.equal(created.rule.createdBy, 'agent');
      const toggled = eng.mail_rule_save({
        id: 'r-agent',
        name: 'Agent rule',
        enabled: false,
        match: { subjectContains: 'alert' },
        actions: [{ type: 'archive' }],
      });
      assert.equal(toggled.rule.createdBy, 'agent');

      // Local-only label pending_op settles in flushPendingOps with zero IMAP connections
      let imapCalls = 0;
      const syncNoImap = new MailSyncEngine({
        db,
        createImapClient: () => {
          imapCalls += 1;
          throw new Error('should not connect IMAP for local label op');
        },
      });
      db.recordPendingOp({
        id: 'op-local-lbl',
        accountId: 'acc-1',
        opType: 'label',
        payload: { messageIds: ['m1'], add: ['Work'] },
        inverse: { opType: 'restore_labels', items: [{ messageId: 'm1', labels: [] }] },
        undoToken: 'undo-lbl-1',
      });
      await syncNoImap.flushPendingOps('acc-1');
      assert.equal(imapCalls, 0);
      assert.equal(db.getPendingOp('op-local-lbl')?.status, 'done');
      db.close();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
