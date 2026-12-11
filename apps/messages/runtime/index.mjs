import path from 'node:path';
import { fileURLToPath } from 'node:url';
import device from 'chariox:app/device@1.2.0';
import events from 'chariox:app/events@1.0.0';
import log from 'chariox:app/log@1.0.0';
import { loadUiActionsFromDisk, MessagesActions } from './actions.mjs';
import { MessagesDatabase } from './db.mjs';
import { StandingRulesEngine } from './standing-rules.mjs';

const BROKER = globalThis[Symbol.for('chariox.app.broker.v1')];
const APP_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DATA_DIR = BROKER?.paths?.dataDir || path.join(process.cwd(), 'data');

const db = new MessagesDatabase(DATA_DIR);
const uiActions = loadUiActionsFromDisk(APP_ROOT);

let actions;
const rules = new StandingRulesEngine({
  db,
  onAutoReply: ({ recipient, text }) => actions.messagesSend({ recipient, text }, { actor: 'rule' }),
});

actions = new MessagesActions({
  db,
  rules,
  device,
  events,
  log,
  uiActions,
});

export default {
  tools: {
    view_actions: () => actions.viewActions(),
    view_state: () => actions.viewState(),
    view_changes: (input) => actions.viewChanges(input),
    messages_threads: (input) => actions.messagesThreads(input),
    messages_read: (input) => actions.messagesRead(input),
    messages_search: (input) => actions.messagesSearch(input),
    messages_summarize_thread: (input) => actions.messagesSummarizeThread(input),
    messages_contacts: (input) => actions.messagesContacts(input),
    messages_send_preview: (input) => actions.messagesSendPreview(input),
    messages_send: (input) => actions.messagesSend(input),
    messages_reply: (input) => actions.messagesReply(input),
    messages_sync: () => actions.messagesSync(),
    messages_mark_read: (input) => actions.messagesMarkRead(input),
    messages_delete: (input) => actions.messagesDelete(input),
    messages_rules_list: () => actions.messagesRulesList(),
    messages_rule_save: (input) => actions.messagesRuleSave(input),
    messages_rule_delete: (input) => actions.messagesRuleDelete(input),
    messages_activity_log: (input) => actions.messagesActivityLog(input),
  },
  events: {},
  lifecycle: {
    async startup() {
      await actions.messagesSync().catch(() => {});
    },
    shutdown() {
      db.close();
    },
  },
};
