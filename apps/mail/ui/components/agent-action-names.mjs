// What an agent can do in Mail, in words for the person who allows it.
const NAMES = {
  mail_accounts: 'See your mail accounts',
  mail_folders: 'See your folders',
  mail_sync: 'Fetch new mail',
  mail_search: 'Search your mail',
  mail_read: 'Read your mail',
  mail_attachment_stage: 'Add a file to a draft',
  mail_attachment_fetch: 'Get a file from an email',
  mail_attachment_read: 'Read a file from an email',
  mail_draft: 'Write a draft and show it to you',
  mail_open_compose: 'Open the window for a new message',
  mail_draft_get: 'Read your drafts',
  mail_send: 'Send a message',
  mail_move: 'Move emails to another folder',
  mail_flag: 'Mark emails as read or starred',
  mail_label: 'Label emails',
  mail_archive: 'Archive emails',
  mail_delete: 'Move emails to Trash',
  mail_delete_permanent: 'Delete emails for good',
  mail_unsubscribe: 'Unsubscribe from a mailing list',
  mail_setup_discover: 'Look up the servers of an email address',
  mail_setup_plan: 'Look up how an email address is connected',
  mail_undo: 'Undo a change',
  mail_connect_caldav: 'Connect the calendar of a mail account',
  mail_account_register: 'Add or change a mail account',
  mail_sign_in: 'Add a mail account with a sign-in you do yourself',
  mail_sign_in_status: 'See how a sign-in ended',
  mail_open_add_account: 'Open the form for a new mail account',
  mail_account_remove: 'Remove a mail account',
  mail_outbox_reconcile: 'Send or take back messages in the Outbox',
  mail_preferences: 'Change the settings of Mail',
  mail_rules_list: 'See your rules for incoming mail',
  mail_rule_save: 'Add or change a rule for incoming mail',
  mail_rule_delete: 'Delete a rule for incoming mail',
  mail_activity_log: 'See what agents and rules did in Mail',
  mail_send_permission_status: 'See which accounts it may send from',
};

const EFFECTS = { read: 'Only looks', write: 'Makes changes', approval: 'Asks you first', person_confirmed: 'Asks you first' };

export const agentActionName = (name) => NAMES[name] ?? name.replace(/^mail_/, '').replaceAll('_', ' ');
export const agentActionEffect = (effect) => EFFECTS[effect] ?? '';
