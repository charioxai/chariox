// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import contacts from 'chariox:app/contacts@1.2.0';
import dns from 'chariox:app/dns@1.2.0';
import events from 'chariox:app/events@1.0.0';
import log from 'chariox:app/log@1.0.0';
import notifications from 'chariox:app/notifications@1.0.0';
import tcp from 'chariox:app/tcp@1.2.0';
import { loadUiActionsFromDisk, MailActions } from './actions.mjs';
import { brokerHttpsFetch } from './broker-transport.mjs';
import { MailDatabase } from './db.mjs';
import { MailOutboxService } from './outbox.mjs';
import { createStandingRulesEngine } from './standing-rules.mjs';
import { ReceivedFiles } from './received-files.mjs';
import { MailSyncEngine, syncWhole } from './sync-engine.mjs';

const BROKER = globalThis[Symbol.for('chariox.app.broker.v1')];
const APP_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DATA_DIR = BROKER?.paths?.dataDir || path.join(process.cwd(), 'data');

const db = new MailDatabase(DATA_DIR);
const uiActions = loadUiActionsFromDisk(APP_ROOT);
let actions;
let rules;

const sync = new MailSyncEngine({
  db,
  tcp,
  events,
  notifications,
  log,
  onChange: (kind, detail) => actions?.recordChange(kind, detail),
  onMailReceived: (payload) => rules?.evaluateMessage(payload),
  onReconnect: () => {
    outbox.reconcileOutbox({ retryQueued: true, ignoreBackoff: true }).catch((err) => {
      log.write('debug', 'reconnect outbox reconciliation failed', JSON.stringify({ error: err?.message ?? String(err) }));
    });
  },
});

const files = new ReceivedFiles({ db, sync, log });

const outbox = new MailOutboxService({
  db,
  tcp,
  notifications,
  log,
  onChange: (kind, detail) => actions?.recordChange(kind, detail),
  // What was just sent is there when the person looks into Sent.
  onSent: (accountId) => void sync.syncAccount(accountId, 'sent').catch(() => {}),
});

actions = new MailActions({
  tcp,
  db,
  sync,
  outbox,
  dns,
  fetchFn: (url, opts) => brokerHttpsFetch(tcp, url, opts),
  notifications,
  log,
  uiActions,
  contacts,
});

rules = createStandingRulesEngine({
  db: db.db,
  executors: {
    mail_label: (input) => actions.mailLabel(input),
    mail_move: (input) => actions.mailMove(input),
    mail_archive: (input) => actions.mailArchive(input),
    mail_flag: (input) => actions.mailFlag(input),
    mail_draft: async (input) => {
      await actions.refreshOwnerSenderNames(input?.accountId ?? null);
      return actions.mailDraft(input);
    },
    mail_undo: (input) => actions.mailUndo(input),
  },
});

export default {
  tools: {
    view_actions: () => actions.viewActions(),
    view_state: () => actions.viewState(),
    view_changes: (input) => actions.viewChanges(input),
    view_account: () => actions.viewAccount(),
    mail_send_preview: (input) => actions.mailSendPreview(input),
    mail_delete_permanent_preview: (input) => actions.mailDeletePermanentPreview(input),
    mail_account_register_preview: (input) => actions.mailAccountRegisterPreview(input),
    mail_account_remove_preview: (input) => actions.mailAccountRemovePreview(input),
    mail_outbox_reconcile_preview: (input) => actions.mailOutboxReconcilePreview(input),
    mail_preferences_preview: (input) => actions.mailPreferencesPreview(input),
    mail_connect_caldav_preview: (input) => actions.mailConnectCalDavPreview(input),
    mail_connect_caldav: (input) => actions.mailConnectCalDav(input),
    mail_accounts: async () => {
      await actions.refreshOwnerSenderNames();
      return actions.mailAccounts();
    },
    mail_account_register: (input) => actions.mailAccountRegister(input),
    mail_sign_in: (input) => actions.mailSignIn(input),
    mail_sign_in_status: () => actions.mailSignInStatus(),
    mail_open_add_account: (input) => actions.mailOpenAddAccount(input),
    mail_account_remove: async (input) => {
      const account = db.getAccount(input.accountId);
      if (account?.vaultBindingId) {
        if (typeof tcp.revokeAccount === 'function') {
          await tcp.revokeAccount(account.vaultAccountLabel, account.vaultBindingId);
        } else {
          await tcp.disconnectCalendar(account.vaultAccountLabel, account.vaultBindingId);
        }
      }
      return actions.mailAccountRemove(input);
    },
    mail_folders: (input) => actions.mailFolders(input),
    mail_sync: (input) => actions.mailSync(input),
    mail_people: (input) => actions.mailPeople(input),
    mail_search: (input) => actions.mailSearch(input),
    mail_read: (input) => actions.mailRead(input),
    mail_attachment_stage: (input) => actions.mailAttachmentStage(input),
    mail_attachment_fetch: (input) => files.fetch(input),
    mail_attachment_read: (input) => files.read(input),
    mail_draft: async (input) => {
      await actions.refreshOwnerSenderNames(input?.accountId ?? null);
      return actions.mailDraft(input);
    },
    mail_open_compose: (input) => actions.mailOpenCompose(input),
    mail_draft_get: (input) => actions.mailDraftGet(input),
    mail_send: (input) => actions.mailSend(input),
    mail_move: (input) => actions.mailMove(input),
    mail_flag: (input) => actions.mailFlag(input),
    mail_label: (input) => actions.mailLabel(input),
    mail_archive: (input) => actions.mailArchive(input),
    mail_delete: (input) => actions.mailDelete(input),
    mail_delete_permanent: (input) => actions.mailDeletePermanent(input),
    mail_unsubscribe: (input) => actions.mailUnsubscribe(input),
    mail_setup_discover: (input) => actions.mailSetupDiscover(input),
    mail_setup_plan: (input) => actions.mailSetupPlan(input),
    mail_undo: (input) => actions.mailUndo(input),
    mail_outbox_reconcile: (input) => actions.mailOutboxReconcile(input),
    mail_preferences: (input) => actions.mailPreferences(input),
    mail_rules_list: (input) => rules.mail_rules_list(input),
    mail_rule_save: (input) => rules.mail_rule_save(input),
    mail_rule_delete: (input) => rules.mail_rule_delete(input),
    mail_activity_log: (input) => rules.mail_activity_log(input),
  },
  events: {},
  lifecycle: {
    async startup() {
      try {
        files.prune();
      } catch (err) {
        log.write('warn', 'unused files were not cleared', JSON.stringify({ error: err?.message ?? String(err) }));
      }
      try {
        db.recoverInterruptedPendingOps();
      } catch (err) {
        log.write('warn', 'startup pending_ops recovery failed', JSON.stringify({ error: err?.message ?? String(err) }));
      }
      try {
        await outbox.reconcileOutbox({ retryQueued: true });
      } catch (err) {
        log.write('warn', 'startup outbox reconciliation failed', JSON.stringify({ error: err?.message ?? String(err) }));
      }
      outbox.armScheduledTimer();
      const accounts = db.listAccounts();
      for (const acc of accounts) {
        sync.startIdle(acc.id);
        syncWhole(sync, acc.id).catch((err) => {
          log.write('debug', 'startup catch-up sync failed', JSON.stringify({ accountId: acc.id, error: err?.message ?? String(err) }));
        });
      }
      actions.resumeSignIns();
      outbox.startAutoReconcile();
      sync.startPeriodicPoll();
      return { started: true, accounts: accounts.length };
    },
    async health_check() {
      return { status: 'ok', accounts: db.listAccounts().length };
    },
    async shutdown() {
      actions.stopSignIns();
      outbox.stopScheduledTimer();
      outbox.stopAutoReconcile();
      sync.stopPeriodicPoll();
      sync.stopAllIdle();
      db.close();
      return { stopped: true };
    },
  },
};
