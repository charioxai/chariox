/**
 * Chariox Mail — M5 Standing Rules Engine, Audit Activity Log & Send Permission Status
 *
 * Covers MAIL.md §3.3 (StandingClass::SendMessage), §5, §8 (`mail/M5-RULES`, `mail/M5-SEND-PERM`)
 * and MAIL_PARITY.md AGT-03 / AGT-04:
 *   - Durable SQLite `mail_rules` + `mail_agent_activity` tables (node:sqlite DatabaseSync)
 *     that survive kernel restarts without losing rules, run counters, or undoable audit history.
 *   - Automatic rule evaluation when incoming `mail_received` events arrive, recording every
 *     autonomous action and its `undoToken` in `mail_agent_activity`.
 *   - Tools: `mail_rules_list`, `mail_rule_save`, `mail_rule_delete`, `mail_activity_log`.
 *   - Per-account `mail_send_permission_status` summarizing `StandingClass::SendMessage`,
 *     `/app standing grant|revoke`, vault-binding rebind invalidation, and `/sudo` (`APP-CONFIRM-01`).
 */

import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';

export const STANDING_CLASS_SEND_MESSAGE = 'send_message';
export const MAIL_APP_ID = 'com.chariox.mail';

export const RULE_ACTION_TYPES = Object.freeze([
  'label',
  'move',
  'archive',
  'flag',
  'draft_reply',
]);

export const ACTIVITY_ACTION_TYPES = Object.freeze([
  'label',
  'move',
  'archive',
  'flag',
  'draft_reply',
  'send',
  'delete',
]);

export const STANDING_RULES_SCHEMA_SQL = `
CREATE TABLE IF NOT EXISTS mail_rules (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  account_id TEXT,
  enabled INTEGER NOT NULL DEFAULT 1,
  match_json TEXT NOT NULL,
  actions_json TEXT NOT NULL,
  created_by TEXT NOT NULL DEFAULT 'user',
  run_count INTEGER NOT NULL DEFAULT 0,
  last_run_at_ms INTEGER,
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mail_rules_account_enabled
  ON mail_rules(account_id, enabled);

CREATE TABLE IF NOT EXISTS mail_agent_activity (
  id TEXT PRIMARY KEY,
  account_id TEXT NOT NULL,
  message_id TEXT,
  thread_id TEXT,
  occurrence_id TEXT,
  rule_id TEXT,
  rule_name TEXT,
  actor TEXT NOT NULL,
  action_type TEXT NOT NULL,
  summary TEXT NOT NULL,
  details_json TEXT NOT NULL DEFAULT '{}',
  undo_token TEXT,
  undone_at_ms INTEGER,
  created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_mail_agent_activity_created
  ON mail_agent_activity(created_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_mail_agent_activity_account
  ON mail_agent_activity(account_id, created_at_ms DESC);
CREATE INDEX IF NOT EXISTS idx_mail_agent_activity_undo
  ON mail_agent_activity(undo_token);

CREATE TABLE IF NOT EXISTS mail_rule_executions (
  rule_id TEXT NOT NULL,
  occurrence_id TEXT NOT NULL,
  executed_at_ms INTEGER NOT NULL,
  PRIMARY KEY (rule_id, occurrence_id)
);
`;

export function initStandingRulesSchema(db) {
  db.exec(STANDING_RULES_SCHEMA_SQL);
  return db;
}

export function openStandingRulesDb(dbPath) {
  if (dbPath !== ':memory:') {
    fs.mkdirSync(path.dirname(dbPath), { recursive: true });
  }
  const db = new DatabaseSync(dbPath);
  db.exec('PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;');
  initStandingRulesSchema(db);
  return db;
}

function normalizeText(val) {
  return typeof val === 'string' ? val.trim() : '';
}

function extractSenderParts(fromField, explicitDomain = '') {
  let raw = '';
  if (typeof fromField === 'string') {
    raw = fromField;
  } else if (fromField && typeof fromField === 'object') {
    raw = [fromField.name, fromField.address].filter(Boolean).join(' ');
  }
  const angleMatch = raw.match(/<([^>]+)>/);
  const address = (
    (typeof fromField === 'object' && fromField?.address) ||
    (angleMatch ? angleMatch[1] : raw)
  )
    .trim()
    .toLowerCase();
  const domain =
    normalizeText(explicitDomain).toLowerCase() ||
    (address.includes('@') ? address.split('@').pop().trim() : '');
  return { raw: raw.toLowerCase(), address, domain };
}

const ALLOWED_MATCH_KEYS = new Set([
  'folder',
  'fromDomain',
  'fromContains',
  'toContains',
  'subjectContains',
  'hasAttachments',
  'matchAll',
]);

/**
 * Validates and normalizes a standing rule payload prior to persistence.
 */
export function normalizeStandingRuleInput(input) {
  if (!input || typeof input !== 'object') {
    throw new Error('Standing rule input must be an object');
  }
  const name = normalizeText(input.name);
  if (!name) {
    throw new Error('Standing rule requires a non-empty name');
  }

  const rawMatch = input.match && typeof input.match === 'object' ? input.match : {};
  for (const key of Object.keys(rawMatch)) {
    if (!ALLOWED_MATCH_KEYS.has(key)) {
      const err = new Error(`Unsupported standing rule match key: ${key}`);
      err.code = 'INVALID_RULE_MATCH';
      throw err;
    }
  }
  const match = {};
  if (normalizeText(rawMatch.folder)) match.folder = normalizeText(rawMatch.folder);
  if (normalizeText(rawMatch.fromDomain)) {
    match.fromDomain = normalizeText(rawMatch.fromDomain).toLowerCase().replace(/^@/, '');
  }
  if (normalizeText(rawMatch.fromContains)) {
    match.fromContains = normalizeText(rawMatch.fromContains).toLowerCase();
  }
  if (normalizeText(rawMatch.toContains)) {
    match.toContains = normalizeText(rawMatch.toContains).toLowerCase();
  }
  if (normalizeText(rawMatch.subjectContains)) {
    match.subjectContains = normalizeText(rawMatch.subjectContains);
  }
  if (typeof rawMatch.hasAttachments === 'boolean') {
    match.hasAttachments = rawMatch.hasAttachments;
  }
  if (rawMatch.matchAll === true) {
    match.matchAll = true;
  }
  if (Object.keys(match).length === 0) {
    const err = new Error(
      'Standing rule match must specify at least one condition (or set matchAll: true explicitly)',
    );
    err.code = 'INVALID_RULE_MATCH';
    throw err;
  }

  if (!Array.isArray(input.actions) || input.actions.length === 0) {
    throw new Error('Standing rule requires at least one action');
  }

  const actions = input.actions.map((act, idx) => {
    if (!act || typeof act !== 'object' || !RULE_ACTION_TYPES.includes(act.type)) {
      throw new Error(`Invalid rule action at index ${idx}: ${act?.type}`);
    }
    switch (act.type) {
      case 'label': {
        const add = Array.isArray(act.add) ? act.add.map(normalizeText).filter(Boolean) : [];
        const singleLabel = normalizeText(act.label);
        if (singleLabel && !add.includes(singleLabel)) add.push(singleLabel);
        const remove = Array.isArray(act.remove) ? act.remove.map(normalizeText).filter(Boolean) : [];
        if (add.length === 0 && remove.length === 0) {
          throw new Error('label action requires label, add, or remove');
        }
        return { type: 'label', ...(add.length ? { add } : {}), ...(remove.length ? { remove } : {}) };
      }
      case 'move': {
        const targetFolder = normalizeText(act.targetFolder);
        if (!targetFolder) throw new Error('move action requires targetFolder');
        return { type: 'move', targetFolder };
      }
      case 'archive':
        return { type: 'archive' };
      case 'flag': {
        const out = { type: 'flag' };
        if (typeof act.read === 'boolean') out.read = act.read;
        if (typeof act.starred === 'boolean') out.starred = act.starred;
        if (out.read === undefined && out.starred === undefined) {
          throw new Error('flag action requires read and/or starred boolean');
        }
        return out;
      }
      case 'draft_reply': {
        const bodyTemplate = typeof act.bodyTemplate === 'string' ? act.bodyTemplate : '';
        return {
          type: 'draft_reply',
          bodyTemplate,
          ...(typeof act.subjectPrefix === 'string' ? { subjectPrefix: act.subjectPrefix } : {}),
          ...(typeof act.replyAll === 'boolean' ? { replyAll: act.replyAll } : {}),
        };
      }
      default:
        throw new Error(`Unsupported rule action: ${act.type}`);
    }
  });

  return {
    id: normalizeText(input.id) || `rule_${crypto.randomBytes(6).toString('hex')}`,
    name,
    accountId: normalizeText(input.accountId) || null,
    enabled: input.enabled === undefined ? true : Boolean(input.enabled),
    match,
    actions,
    createdBy: normalizeText(input.createdBy) || 'user',
  };
}

const NON_INBOX_SPECIAL_USES = new Set(['sent', 'drafts', 'all', 'archive', 'trash', 'spam', 'junk']);

function isIncomingInboxFolder(folder, specialUse = null) {
  const su = String(specialUse || '').trim().toLowerCase();
  if (su === 'inbox') return true;
  if (su && NON_INBOX_SPECIAL_USES.has(su)) return false;
  const f = String(folder || '').trim().toLowerCase();
  if (!f) return true; // Direct unit/event callers that omit folder default to incoming mail
  return f === 'inbox';
}

/**
 * Pure matcher checking whether a normalized `mail_received` event matches a standing rule.
 */
export function matchesStandingRule(rule, messageEvent) {
  if (!rule?.enabled || !messageEvent) return false;

  const msgAccount = messageEvent.accountId || messageEvent.account || '';
  if (rule.accountId && msgAccount !== rule.accountId) {
    return false;
  }

  const m = rule.match || {};
  if (m.folder) {
    const msgFolder = String(messageEvent.folder || '').trim().toLowerCase();
    if (msgFolder !== m.folder.toLowerCase()) return false;
  } else if (!isIncomingInboxFolder(messageEvent.folder, messageEvent.folderSpecialUse)) {
    return false;
  }

  const sender = extractSenderParts(messageEvent.from, messageEvent.fromDomain);
  if (m.fromDomain) {
    const target = m.fromDomain.toLowerCase();
    const matchesDomain = sender.domain === target || sender.domain.endsWith(`.${target}`);
    if (!matchesDomain) return false;
  }

  if (m.fromContains) {
    const needle = m.fromContains.toLowerCase();
    if (!sender.raw.includes(needle) && !sender.address.includes(needle)) {
      return false;
    }
  }

  if (m.toContains) {
    const needle = m.toContains.toLowerCase();
    const rawTo = messageEvent.to;
    let toHaystack = '';
    if (Array.isArray(rawTo)) {
      toHaystack = rawTo
        .map((r) => (typeof r === 'string' ? r : `${r?.name || ''} ${r?.address || ''}`))
        .join(' ')
        .toLowerCase();
    } else if (typeof rawTo === 'string') {
      toHaystack = rawTo.toLowerCase();
    }
    if (!toHaystack.includes(needle)) {
      return false;
    }
  }

  if (m.subjectContains) {
    const subj = String(messageEvent.subject || '').toLowerCase();
    if (!subj.includes(m.subjectContains.toLowerCase())) {
      return false;
    }
  }

  const wantAttachments = typeof m.hasAttachments === 'boolean' ? m.hasAttachments : m.hasAttachment;
  if (typeof wantAttachments === 'boolean') {
    const hasAtt = Boolean(messageEvent.hasAttachments ?? messageEvent.hasAttachment);
    if (hasAtt !== wantAttachments) return false;
  }

  return true;
}

function renderReplyTemplate(template, event) {
  const sender = extractSenderParts(event.from, event.fromDomain);
  const rawFrom = typeof event.from === 'string'
    ? event.from
    : event.from?.name || event.from?.address || sender.address;
  const subject = String(event.subject || '(no subject)');
  const base = template || 'Thanks for reaching out — following up on "{{subject}}".';
  return base
    .replaceAll('{{from}}', rawFrom)
    .replaceAll('{{senderEmail}}', sender.address)
    .replaceAll('{{subject}}', subject);
}

function hydrateRuleRow(row) {
  if (!row) return null;
  return {
    id: row.id,
    name: row.name,
    accountId: row.account_id ?? null,
    enabled: Boolean(row.enabled),
    match: JSON.parse(row.match_json || '{}'),
    actions: JSON.parse(row.actions_json || '[]'),
    createdBy: row.created_by,
    runCount: Number(row.run_count || 0),
    lastRunAtMs: row.last_run_at_ms ?? null,
    createdAtMs: Number(row.created_at_ms),
    updatedAtMs: Number(row.updated_at_ms),
  };
}

function hydrateActivityRow(row) {
  if (!row) return null;
  return {
    id: row.id,
    accountId: row.account_id,
    messageId: row.message_id ?? null,
    threadId: row.thread_id ?? null,
    occurrenceId: row.occurrence_id ?? null,
    ruleId: row.rule_id ?? null,
    ruleName: row.rule_name ?? null,
    actor: row.actor,
    actionType: row.action_type,
    summary: row.summary,
    details: JSON.parse(row.details_json || '{}'),
    undoToken: row.undo_token ?? null,
    undoneAtMs: row.undone_at_ms ?? null,
    createdAtMs: Number(row.created_at_ms),
  };
}

/**
 * Summarizes per-account `StandingClass::SendMessage` status & `/app standing` / `/sudo` policy
 * (`mail/M5-SEND-PERM`, MAIL.md §3.3 & §5).
 */
export function evaluateAccountSendPermission({
  account,
  grants = [],
  sudoActive = false,
  nowMs = Date.now(),
}) {
  const accountId = account?.id || account?.accountId || '';
  const vaultAccountLabel = account?.vaultAccountLabel || account?.vault_account_label || '';
  const standingAccount = vaultAccountLabel || accountId;
  const vaultBindingId = account?.vaultBindingId || account?.vault_binding_id || '';
  const accountGrants = (Array.isArray(grants) ? grants : []).filter(
    (g) =>
      g &&
      g.class === STANDING_CLASS_SEND_MESSAGE &&
      (g.account === '*' ||
        g.account === accountId ||
        g.accountId === accountId ||
        (vaultAccountLabel && (g.account === vaultAccountLabel || g.accountId === vaultAccountLabel))),
  );

  let activeGrant = null;
  let rebindInvalidated = false;

  for (const grant of accountGrants) {
    if (grant.revoked || grant.revokedAtMs) continue;
    if (grant.expiresAtMs && grant.expiresAtMs <= nowMs) continue;
    if (typeof grant.maxUses === 'number' && typeof grant.useCount === 'number' && grant.useCount >= grant.maxUses) {
      continue;
    }
    const grantBinding = grant.vaultBindingId || grant.vault_binding_id || '';
    if (vaultBindingId && grantBinding && grantBinding !== vaultBindingId) {
      // MAIL.md §3.3: vault_binding_id change automatically invalidates standing send permission
      rebindInvalidated = true;
      continue;
    }
    activeGrant = grant;
    break;
  }

  let mode = 'confirmation_required';
  let canSendAutonomously = false;
  let reason = 'Agents create drafts only; mail_send requires owner app_view_confirmation card.';

  if (activeGrant) {
    mode = 'standing_granted';
    canSendAutonomously = true;
    reason = 'Active owner StandingClass::SendMessage grant allows autonomous sending with audit logging.';
  } else if (sudoActive) {
    mode = 'sudo_active';
    canSendAutonomously = true;
    reason = 'Live owner-approved /sudo task active (APP-CONFIRM-01); agent may send without an extra confirmation card.';
  } else if (rebindInvalidated) {
    mode = 'rebind_invalidated';
    canSendAutonomously = false;
    reason = 'Previous standing send grant was invalidated when the account Vault binding changed; owner must re-grant.';
  }

  return {
    accountId,
    email: account?.email || '',
    displayName: account?.displayName || account?.email || accountId,
    vaultBindingId: vaultBindingId || null,
    standingClass: STANDING_CLASS_SEND_MESSAGE,
    mode,
    canSendAutonomously,
    requiresConfirmationCard: !canSendAutonomously,
    sudoActive: Boolean(sudoActive),
    grant: activeGrant
      ? {
          id: activeGrant.id || null,
          expiresAtMs: activeGrant.expiresAtMs ?? null,
          useCount: activeGrant.useCount ?? 0,
          maxUses: activeGrant.maxUses ?? null,
        }
      : null,
    reason,
    commands: {
      grant: `/app standing grant ${MAIL_APP_ID} ${STANDING_CLASS_SEND_MESSAGE} --account ${standingAccount}`,
      revoke: `/app standing revoke ${MAIL_APP_ID} ${STANDING_CLASS_SEND_MESSAGE} --account ${standingAccount}`,
      list: `/app standing list ${MAIL_APP_ID}`,
      sudo: '/sudo',
    },
  };
}

/**
 * Tool helper `mail_send_permission_status`: summarizes per-account autonomous send permission.
 */
export function mail_send_permission_status({
  accounts = [],
  grants = null,
  standingGrants = null,
  sudoActive = null,
  inLiveSudo = null,
  accountId = null,
  nowMs = Date.now(),
} = {}) {
  const grantDataAvailable = Array.isArray(grants) || Array.isArray(standingGrants);
  const effectiveGrants = Array.isArray(grants) ? grants : (Array.isArray(standingGrants) ? standingGrants : []);
  const effectiveSudo = Boolean(sudoActive ?? inLiveSudo ?? false);
  const filtered = accountId
    ? accounts.filter(
        (a) =>
          (a.id || a.accountId) === accountId ||
          (a.vaultAccountLabel || a.vault_account_label) === accountId,
      )
    : accounts;
  const statuses = filtered.map((account) => {
    const evaluated = evaluateAccountSendPermission({
      account,
      grants: effectiveGrants,
      sudoActive: effectiveSudo,
      nowMs,
    });
    if (!grantDataAvailable && !effectiveSudo) {
      return {
        ...evaluated,
        grantDataAvailable: false,
        mode: 'kernel_managed_unknown',
        canSendAutonomously: null,
        reason: 'Live kernel standing grants are not exposed to the Mail view; run /app standing list to inspect active grants.',
      };
    }
    return { ...evaluated, grantDataAvailable: true };
  });
  return {
    authority: 'advisory_summary',
    enforcedBy: 'kernel',
    grantDataAvailable,
    standingClass: STANDING_CLASS_SEND_MESSAGE,
    sudoActive: effectiveSudo,
    accounts: statuses,
    ...(statuses.length === 1 ? { mode: statuses[0].mode, canSendAutonomously: statuses[0].canSendAutonomously } : {}),
  };
}

/**
 * Durable Standing Rules & Agent Activity Engine backed by SQLite (`node:sqlite`).
 */
export function createStandingRulesEngine({
  db,
  dbPath = null,
  executors = {},
  listAccounts = null,
  now = () => Date.now(),
} = {}) {
  const ownedDb = !db;
  const conn = db || openStandingRulesDb(dbPath || ':memory:');
  if (db) initStandingRulesSchema(conn);

  function mail_rules_list({ accountId = null, enabledOnly = false } = {}) {
    const clauses = [];
    const params = [];
    if (accountId) {
      clauses.push('(account_id = ? OR account_id IS NULL)');
      params.push(accountId);
    }
    if (enabledOnly) {
      clauses.push('enabled = 1');
    }
    const where = clauses.length ? `WHERE ${clauses.join(' AND ')}` : '';
    const rows = conn
      .prepare(`SELECT * FROM mail_rules ${where} ORDER BY created_at_ms ASC, id ASC`)
      .all(...params);
    return { rules: rows.map(hydrateRuleRow) };
  }

  function mail_rule_save(input) {
    const normalized = normalizeStandingRuleInput(input);
    const ts = now();
    const existing = conn.prepare('SELECT * FROM mail_rules WHERE id = ?').get(normalized.id);

    if (existing) {
      const preservedCreatedBy =
        normalizeText(input?.createdBy) || existing.created_by || normalized.createdBy;
      conn
        .prepare(
          `UPDATE mail_rules
           SET name = ?, account_id = ?, enabled = ?, match_json = ?, actions_json = ?,
               created_by = ?, updated_at_ms = ?
           WHERE id = ?`,
        )
        .run(
          normalized.name,
          normalized.accountId,
          normalized.enabled ? 1 : 0,
          JSON.stringify(normalized.match),
          JSON.stringify(normalized.actions),
          preservedCreatedBy,
          ts,
          normalized.id,
        );
      const updated = conn.prepare('SELECT * FROM mail_rules WHERE id = ?').get(normalized.id);
      return { rule: hydrateRuleRow(updated), created: false };
    }

    conn
      .prepare(
        `INSERT INTO mail_rules
          (id, name, account_id, enabled, match_json, actions_json, created_by, run_count, last_run_at_ms, created_at_ms, updated_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, 0, NULL, ?, ?)`,
      )
      .run(
        normalized.id,
        normalized.name,
        normalized.accountId,
        normalized.enabled ? 1 : 0,
        JSON.stringify(normalized.match),
        JSON.stringify(normalized.actions),
        normalized.createdBy,
        ts,
        ts,
      );
    const inserted = conn.prepare('SELECT * FROM mail_rules WHERE id = ?').get(normalized.id);
    return { rule: hydrateRuleRow(inserted), created: true };
  }

  function mail_rule_delete(input = {}) {
    const ruleId = normalizeText(input.ruleId ?? input.id);
    if (!ruleId) throw new Error('mail_rule_delete requires ruleId');
    const info = conn.prepare('DELETE FROM mail_rules WHERE id = ?').run(ruleId);
    return { deleted: Number(info.changes) > 0, ruleId };
  }

  function recordActivity({
    accountId,
    messageId = null,
    threadId = null,
    occurrenceId = null,
    ruleId = null,
    ruleName = null,
    actor = 'standing_rule',
    actionType,
    summary,
    details = {},
    undoToken = null,
  }) {
    if (!ACTIVITY_ACTION_TYPES.includes(actionType)) {
      throw new Error(`Invalid activity actionType: ${actionType}`);
    }
    const id = `act_${crypto.randomBytes(6).toString('hex')}`;
    const ts = now();
    conn
      .prepare(
        `INSERT INTO mail_agent_activity
          (id, account_id, message_id, thread_id, occurrence_id, rule_id, rule_name, actor, action_type, summary, details_json, undo_token, undone_at_ms, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, ?)`,
      )
      .run(
        id,
        String(accountId || ''),
        messageId,
        threadId,
        occurrenceId,
        ruleId,
        ruleName,
        String(actor || 'standing_rule'),
        actionType,
        String(summary || ''),
        JSON.stringify(details || {}),
        undoToken,
        ts,
      );
    const row = conn.prepare('SELECT * FROM mail_agent_activity WHERE id = ?').get(id);
    return hydrateActivityRow(row);
  }

  function mail_activity_log({
    accountId = null,
    ruleId = null,
    actionType = null,
    includeUndone = true,
    limit = 50,
  } = {}) {
    const clauses = [];
    const params = [];
    if (accountId) {
      clauses.push('account_id = ?');
      params.push(accountId);
    }
    if (ruleId) {
      clauses.push('rule_id = ?');
      params.push(ruleId);
    }
    if (actionType) {
      clauses.push('action_type = ?');
      params.push(actionType);
    }
    if (!includeUndone) {
      clauses.push('undone_at_ms IS NULL');
    }
    const where = clauses.length ? `WHERE ${clauses.join(' AND ')}` : '';
    const clampedLimit = Math.max(1, Math.min(200, Number(limit) || 50));

    const totalRow = conn
      .prepare(`SELECT COUNT(*) AS cnt FROM mail_agent_activity ${where}`)
      .get(...params);
    const rows = conn
      .prepare(
        `SELECT * FROM mail_agent_activity ${where}
         ORDER BY created_at_ms DESC, rowid DESC
         LIMIT ?`,
      )
      .all(...params, clampedLimit);

    return {
      entries: rows.map(hydrateActivityRow),
      total: Number(totalRow?.cnt || 0),
    };
  }

  function markActivityUndone(undoToken) {
    if (!undoToken) return { updated: 0 };
    const ts = now();
    const info = conn
      .prepare('UPDATE mail_agent_activity SET undone_at_ms = ? WHERE undo_token = ? AND undone_at_ms IS NULL')
      .run(ts, undoToken);
    return { updated: Number(info.changes), undoneAtMs: ts };
  }

  async function undoActivity({ undoToken = null, activityId = null } = {}) {
    let token = undoToken;
    if (!token && activityId) {
      const row = conn.prepare('SELECT undo_token FROM mail_agent_activity WHERE id = ?').get(activityId);
      token = row?.undo_token || null;
    }
    if (!token) {
      throw new Error('undoActivity requires a valid undoToken or activityId with undoToken');
    }
    let undoResult = null;
    if (typeof executors.mail_undo === 'function') {
      undoResult = await executors.mail_undo({ undoToken: token });
    }
    const mark = markActivityUndone(token);
    return { undone: true, undoToken: token, updatedRows: mark.updated, result: undoResult };
  }

  /**
   * Executes a single rule action against the injected Mail action executors.
   */
  async function executeRuleAction(rule, action, event) {
    const accountId = event.accountId || event.account || '';
    const messageId = event.messageId || event.id;
    const threadId = event.threadId || null;
    const occurrenceId = event.occurrenceId || null;
    const subject = event.subject || '(no subject)';

    switch (action.type) {
      case 'label': {
        if (typeof executors.mail_label !== 'function') {
          throw new Error('Executor mail_label is not configured');
        }
        const res = await executors.mail_label({
          messageIds: [messageId],
          ...(action.add ? { add: action.add } : {}),
          ...(action.remove ? { remove: action.remove } : {}),
        });
        const labelDesc = [
          action.add?.length ? `+${action.add.join(', ')}` : '',
          action.remove?.length ? `-${action.remove.join(', ')}` : '',
        ]
          .filter(Boolean)
          .join(' ');
        const activity = recordActivity({
          accountId,
          messageId,
          threadId,
          occurrenceId,
          ruleId: rule.id,
          ruleName: rule.name,
          actor: `rule:${rule.name}`,
          actionType: 'label',
          summary: `Labeled "${subject}" (${labelDesc})`,
          details: { add: action.add || [], remove: action.remove || [] },
          undoToken: res?.undoToken ?? null,
        });
        return { action, result: res, activity };
      }

      case 'move': {
        if (typeof executors.mail_move !== 'function') {
          throw new Error('Executor mail_move is not configured');
        }
        const res = await executors.mail_move({
          messageIds: [messageId],
          targetFolder: action.targetFolder,
        });
        const activity = recordActivity({
          accountId,
          messageId,
          threadId,
          occurrenceId,
          ruleId: rule.id,
          ruleName: rule.name,
          actor: `rule:${rule.name}`,
          actionType: 'move',
          summary: `Moved "${subject}" to ${action.targetFolder}`,
          details: { targetFolder: action.targetFolder },
          undoToken: res?.undoToken ?? null,
        });
        return { action, result: res, activity };
      }

      case 'archive': {
        if (typeof executors.mail_archive !== 'function') {
          throw new Error('Executor mail_archive is not configured');
        }
        const res = await executors.mail_archive({ messageIds: [messageId] });
        const activity = recordActivity({
          accountId,
          messageId,
          threadId,
          occurrenceId,
          ruleId: rule.id,
          ruleName: rule.name,
          actor: `rule:${rule.name}`,
          actionType: 'archive',
          summary: `Archived "${subject}"`,
          details: {},
          undoToken: res?.undoToken ?? null,
        });
        return { action, result: res, activity };
      }

      case 'flag': {
        if (typeof executors.mail_flag !== 'function') {
          throw new Error('Executor mail_flag is not configured');
        }
        const payload = { messageIds: [messageId] };
        if (typeof action.read === 'boolean') payload.read = action.read;
        if (typeof action.starred === 'boolean') payload.starred = action.starred;
        const res = await executors.mail_flag(payload);
        const flagsDesc = [
          action.read === true ? 'read' : action.read === false ? 'unread' : '',
          action.starred === true ? 'starred' : action.starred === false ? 'unstarred' : '',
        ]
          .filter(Boolean)
          .join(', ');
        const activity = recordActivity({
          accountId,
          messageId,
          threadId,
          occurrenceId,
          ruleId: rule.id,
          ruleName: rule.name,
          actor: `rule:${rule.name}`,
          actionType: 'flag',
          summary: `Marked "${subject}" as ${flagsDesc}`,
          details: payload,
          undoToken: res?.undoToken ?? null,
        });
        return { action, result: res, activity };
      }

      case 'draft_reply': {
        if (typeof executors.mail_draft !== 'function') {
          throw new Error('Executor mail_draft is not configured');
        }
        const sender = extractSenderParts(event.from, event.fromDomain);
        const prefix = action.subjectPrefix ?? 'Re: ';
        const replySubject = /^re:/i.test(subject) ? subject : `${prefix}${subject}`;
        const textBody = renderReplyTemplate(action.bodyTemplate, event);
        const res = await executors.mail_draft({
          accountId,
          to: sender.address ? [sender.address] : [],
          subject: replySubject,
          textBody,
          replyToMessageId: messageId,
          replyAll: Boolean(action.replyAll),
        });
        const activity = recordActivity({
          accountId,
          messageId,
          threadId,
          occurrenceId,
          ruleId: rule.id,
          ruleName: rule.name,
          actor: `rule:${rule.name}`,
          actionType: 'draft_reply',
          summary: `Drafted reply to ${sender.address || 'sender'} for "${subject}"`,
          details: {
            draftId: res?.draftId ?? null,
            draftVersion: res?.draftVersion ?? null,
            to: sender.address ? [sender.address] : [],
            subject: replySubject,
          },
          undoToken: res?.undoToken ?? (res?.draftId ? `draft:${res.draftId}` : null),
        });
        return { action, result: res, activity };
      }

      default:
        throw new Error(`Unsupported rule action: ${action.type}`);
    }
  }

  /**
   * Evaluates all enabled standing rules against an incoming `mail_received` event.
   * Deduplicates on `(rule_id, occurrence_id)` so event retries never re-apply rules.
   */
  async function evaluateMessage(event) {
    const accountId = event?.accountId || event?.account || '';
    const messageId = event?.messageId || event?.id || null;
    const occurrenceId = event?.occurrenceId || null;

    const { rules } = mail_rules_list({ accountId: accountId || null, enabledOnly: true });
    const matchedRuleIds = [];
    const executedActions = [];
    const errors = [];

    for (const rule of rules) {
      if (!matchesStandingRule(rule, event)) continue;

      if (occurrenceId) {
        const already = conn
          .prepare('SELECT 1 FROM mail_rule_executions WHERE rule_id = ? AND occurrence_id = ?')
          .get(rule.id, occurrenceId);
        if (already) continue;
      }

      matchedRuleIds.push(rule.id);
      let ruleHadSuccess = false;

      for (const action of rule.actions) {
        try {
          const outcome = await executeRuleAction(rule, action, event);
          executedActions.push(outcome);
          ruleHadSuccess = true;
        } catch (err) {
          errors.push({ ruleId: rule.id, actionType: action.type, error: err?.message || String(err) });
        }
      }

      if (ruleHadSuccess) {
        const ts = now();
        conn
          .prepare('UPDATE mail_rules SET run_count = run_count + 1, last_run_at_ms = ? WHERE id = ?')
          .run(ts, rule.id);
        if (occurrenceId) {
          conn
            .prepare(
              'INSERT OR IGNORE INTO mail_rule_executions (rule_id, occurrence_id, executed_at_ms) VALUES (?, ?, ?)',
            )
            .run(rule.id, occurrenceId, ts);
        }
      }
    }

    return {
      occurrenceId,
      messageId,
      matchedRuleIds,
      executedActions,
      errors,
    };
  }

  return {
    db: conn,
    mail_rules_list,
    mail_rule_save,
    mail_rule_delete,
    mail_activity_log,
    mail_send_permission_status: (input = {}) =>
      mail_send_permission_status({
        ...input,
        accounts: input.accounts ?? (typeof listAccounts === 'function' ? listAccounts() : []),
      }),
    recordActivity,
    markActivityUndone,
    undoActivity,
    evaluateMessage,
    close() {
      if (ownedDb) conn.close();
    },
  };
}
