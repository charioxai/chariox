import crypto from 'node:crypto';

export class StandingRulesEngine {
  constructor({ db, onAutoReply = null }) {
    this.db = db;
    this.onAutoReply = onAutoReply;
  }

  listRules() {
    return this.db.db
      .prepare('SELECT * FROM sms_rules ORDER BY created_at_ms ASC')
      .all()
      .map(hydrateRule);
  }

  saveRule({ id = null, name, enabled = true, match = {}, actions = [] }) {
    const cleanName = String(name ?? '').trim();
    if (!cleanName) throw new Error('Rule name is required');
    if (!Array.isArray(actions) || actions.length === 0) {
      throw new Error('Rule must declare at least one action');
    }
    const now = Date.now();
    const ruleId = id ? String(id).trim() : `rule_${crypto.randomBytes(6).toString('hex')}`;
    const existing = this.db.db.prepare('SELECT created_at_ms FROM sms_rules WHERE id = ?').get(ruleId);
    const createdAt = existing ? Number(existing.created_at_ms) : now;
    this.db.db
      .prepare(
        `INSERT INTO sms_rules (id, name, enabled, match_json, actions_json, created_at_ms, updated_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET
           name = excluded.name,
           enabled = excluded.enabled,
           match_json = excluded.match_json,
           actions_json = excluded.actions_json,
           updated_at_ms = excluded.updated_at_ms`,
      )
      .run(
        ruleId,
        cleanName,
        enabled ? 1 : 0,
        JSON.stringify(match),
        JSON.stringify(actions),
        createdAt,
        now,
      );
    const row = this.db.db.prepare('SELECT * FROM sms_rules WHERE id = ?').get(ruleId);
    return hydrateRule(row);
  }

  deleteRule(id) {
    const res = this.db.db.prepare('DELETE FROM sms_rules WHERE id = ?').run(String(id));
    return { deleted: Number(res.changes) > 0, id: String(id) };
  }

  /**
   * Evaluate enabled standing rules against one newly ingested incoming SMS.
   */
  async evaluateIncoming({ message, thread }) {
    if (message.direction !== 'incoming') return [];
    const rules = this.listRules().filter((r) => r.enabled);
    const executed = [];
    for (const rule of rules) {
      if (!ruleMatches(rule.match, { message, thread })) continue;
      for (const action of rule.actions) {
        if (action.type === 'mark_read') {
          this.db.markThreadRead(thread.threadId);
          executed.push(
            this.db.recordActivity({
              threadId: thread.threadId,
              messageId: message.messageId,
              ruleId: rule.id,
              ruleName: rule.name,
              actor: 'rule',
              actionType: 'mark_read',
              summary: `Marked thread read (${rule.name})`,
            }),
          );
        } else if (action.type === 'tag' && action.tag) {
          this.db.addThreadTag(thread.threadId, action.tag);
          executed.push(
            this.db.recordActivity({
              threadId: thread.threadId,
              messageId: message.messageId,
              ruleId: rule.id,
              ruleName: rule.name,
              actor: 'rule',
              actionType: 'tag',
              summary: `Tagged thread "${action.tag}" (${rule.name})`,
            }),
          );
        } else if (action.type === 'draft_reply' && action.replyText) {
          this.db.setThreadDraft(thread.threadId, action.replyText);
          executed.push(
            this.db.recordActivity({
              threadId: thread.threadId,
              messageId: message.messageId,
              ruleId: rule.id,
              ruleName: rule.name,
              actor: 'rule',
              actionType: 'draft_reply',
              summary: `Prepared draft reply (${rule.name})`,
            }),
          );
        } else if (action.type === 'auto_reply' && action.replyText && this.onAutoReply) {
          await this.onAutoReply({
            threadId: thread.threadId,
            recipient: thread.primaryNumber,
            text: action.replyText,
            rule,
          });
          executed.push(
            this.db.recordActivity({
              threadId: thread.threadId,
              messageId: message.messageId,
              ruleId: rule.id,
              ruleName: rule.name,
              actor: 'rule',
              actionType: 'auto_reply',
              summary: `Sent rule auto-reply (${rule.name})`,
            }),
          );
        }
      }
      this.db.db
        .prepare('UPDATE sms_rules SET run_count = run_count + 1, last_run_at_ms = ? WHERE id = ?')
        .run(Date.now(), rule.id);
    }
    return executed;
  }
}

function ruleMatches(match, { message, thread }) {
  if (!match || typeof match !== 'object') return true;
  if (match.knownContactOnly && !thread.contactId) return false;
  if (match.senderContains) {
    const needle = String(match.senderContains).toLowerCase();
    const hay = `${thread.contactName} ${thread.primaryNumber} ${message.number}`.toLowerCase();
    if (!hay.includes(needle)) return false;
  }
  if (match.textContains) {
    const needle = String(match.textContains).toLowerCase();
    if (!String(message.text).toLowerCase().includes(needle)) return false;
  }
  return true;
}

function hydrateRule(row) {
  return {
    id: row.id,
    name: row.name,
    enabled: Boolean(row.enabled),
    match: JSON.parse(row.match_json || '{}'),
    actions: JSON.parse(row.actions_json || '[]'),
    runCount: Number(row.run_count ?? 0),
    lastRunAtMs: row.last_run_at_ms == null ? null : Number(row.last_run_at_ms),
    createdAtMs: Number(row.created_at_ms),
    updatedAtMs: Number(row.updated_at_ms),
  };
}
