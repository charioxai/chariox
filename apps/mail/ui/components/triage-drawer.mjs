/**
 * Chariox Mail — M5 Collapsible Triage & Agent Activity Drawer UI Component
 *
 * Renders:
 *   1. Recent agent activity (`label`, `move`, `archive`, `flag`, `draft_reply`, `send`),
 *      each recoverable entry carrying a one-click Undo button wired to `mail_undo`.
 *   2. Active standing rules with human-readable match/action summaries, enable/disable toggle,
 *      and delete button.
 *   3. Per-account autonomous send permission badges (`StandingClass::SendMessage`,
 *      `/app standing grant|revoke`, `/sudo`).
 *
 * Structured with pure view-model & HTML builders + an interactive controller so it integrates
 * cleanly into M3's `app.mjs` AND is exhaustively unit-testable in Node without a browser.
 */

export function escapeHtml(str) {
  return String(str ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

export function describeRuleMatch(match = {}) {
  const parts = [];
  if (match.folder) parts.push(`Folder: ${match.folder}`);
  if (match.fromDomain) parts.push(`From @${match.fromDomain}`);
  if (match.fromContains) parts.push(`From contains "${match.fromContains}"`);
  if (match.toContains) parts.push(`To contains "${match.toContains}"`);
  if (match.subjectContains) parts.push(`Subject contains "${match.subjectContains}"`);
  const wantAttachments =
    typeof match.hasAttachments === 'boolean' ? match.hasAttachments : match.hasAttachment;
  if (wantAttachments === true) parts.push('Has attachments');
  if (wantAttachments === false) parts.push('No attachments');
  if (parts.length > 0) return parts.join(' · ');
  return match.matchAll === true ? 'All incoming messages' : 'Custom filter';
}

export function describeRuleActions(actions = []) {
  return actions
    .map((act) => {
      switch (act.type) {
        case 'label':
          return `Label ${(act.add || []).join(', ')}${act.remove?.length ? ` (remove ${act.remove.join(', ')})` : ''}`.trim();
        case 'move':
          return `Move to ${act.targetFolder}`;
        case 'archive':
          return 'Archive';
        case 'flag':
          return [
            act.read === true ? 'Mark read' : act.read === false ? 'Mark unread' : '',
            act.starred === true ? 'Star' : act.starred === false ? 'Unstar' : '',
          ]
            .filter(Boolean)
            .join(', ');
        case 'draft_reply':
          return 'Draft reply';
        default:
          return act.type;
      }
    })
    .join(' → ');
}

export function describeSendPermissionBadge(status) {
  if (status?.mode === 'kernel_managed_unknown' || status?.grantDataAvailable === false) {
    return {
      label: 'Set in Chariox',
      tone: 'neutral',
      detail: 'Whether agents may send from this account without asking you:',
    };
  }
  switch (status?.mode) {
    case 'standing_granted':
      return {
        label: 'May send',
        tone: 'success',
        detail: 'Agents send from this account without asking you.',
      };
    case 'sudo_active':
      return {
        label: 'May send for now',
        tone: 'warning',
        detail: 'You allowed it for a short time with /sudo.',
      };
    case 'rebind_invalidated':
      return {
        label: 'Asks again',
        tone: 'danger',
        detail: 'The account was signed in again since you allowed sending. Allow it again if you want.',
      };
    case 'confirmation_required':
    default:
      return {
        label: 'Asks you',
        tone: 'neutral',
        detail: 'Agents write drafts. You are asked before one is sent.',
      };
  }
}

function actionLabelForActivity(actionType) {
  switch (actionType) {
    case 'label':
      return 'Label';
    case 'move':
      return 'Move';
    case 'archive':
      return 'Archive';
    case 'flag':
      return 'Flag';
    case 'draft_reply':
      return 'Draft reply';
    case 'send':
      return 'Send';
    case 'delete':
      return 'Delete';
    default:
      return actionType || 'Action';
  }
}

/**
 * Pure view-model builder for the M5 Triage / Agent Activity drawer.
 */
export function buildTriageDrawerModel({
  open = false,
  activeTab = 'activity',
  activity = [],
  rules = [],
  sendPermissions = [],
} = {}) {
  const activityItems = (Array.isArray(activity) ? activity : []).map((entry) => ({
    id: entry.id,
    accountId: entry.accountId,
    messageId: entry.messageId ?? null,
    actionType: entry.actionType,
    actionLabel: actionLabelForActivity(entry.actionType),
    actor: entry.actor || 'agent',
    ruleName: entry.ruleName || null,
    summary: entry.summary || '',
    draftId: entry.details?.draftId ?? null,
    undoToken: entry.undoToken ?? null,
    canUndo: Boolean(entry.undoToken && !entry.undoneAtMs),
    isUndone: Boolean(entry.undoneAtMs),
    createdAtMs: entry.createdAtMs || 0,
  }));

  const ruleItems = (Array.isArray(rules) ? rules : []).map((rule) => ({
    id: rule.id,
    name: rule.name,
    accountId: rule.accountId ?? null,
    scopeLabel: rule.accountId ? rule.accountId : 'All accounts',
    enabled: Boolean(rule.enabled),
    matchSummary: describeRuleMatch(rule.match),
    actionsSummary: describeRuleActions(rule.actions),
    runCount: Number(rule.runCount || 0),
    lastRunAtMs: rule.lastRunAtMs ?? null,
  }));

  const permissionItems = (Array.isArray(sendPermissions) ? sendPermissions : []).map((perm) => ({
    accountId: perm.accountId,
    email: perm.email,
    displayName: perm.displayName || perm.email || perm.accountId,
    mode: perm.mode,
    grantDataAvailable: perm.grantDataAvailable !== false,
    canSendAutonomously: Boolean(perm.canSendAutonomously),
    badge: describeSendPermissionBadge(perm),
    commands: perm.commands || {},
  }));

  return {
    open: Boolean(open),
    activeTab,
    counts: {
      activity: activityItems.length,
      undoable: activityItems.filter((a) => a.canUndo).length,
      rules: ruleItems.length,
      activeRules: ruleItems.filter((r) => r.enabled).length,
      autonomousAccounts: permissionItems.filter((p) => p.canSendAutonomously).length,
    },
    activityItems,
    ruleItems,
    permissionItems,
  };
}

/**
 * Renders clean semantic HTML for the collapsible Triage & Agent Activity drawer.
 */
export function renderTriageDrawerHtml(model) {
  const activityHtml =
    model.activityItems.length === 0
      ? '<p class="triage-empty">No recent agent activity yet.</p>'
      : `<ul class="triage-list" data-section="activity">${model.activityItems
          .map((item) => {
            const undoControl = item.canUndo
              ? `<button type="button" class="triage-btn triage-undo-btn" data-triage-action="undo" data-undo-token="${escapeHtml(item.undoToken)}" data-activity-id="${escapeHtml(item.id)}">Undo</button>`
              : item.isUndone
                ? '<span class="triage-badge tone-neutral" data-state="undone">Undone</span>'
                : '';
            const draftControl =
              item.actionType === 'draft_reply' && item.draftId
                ? `<button type="button" class="triage-btn" data-triage-action="open_draft" data-draft-id="${escapeHtml(item.draftId)}">Open draft</button>`
                : '';
            return `<li class="triage-item" data-activity-id="${escapeHtml(item.id)}" data-action-type="${escapeHtml(item.actionType)}">
              <div class="triage-item-head">
                <span class="triage-badge tone-info">${escapeHtml(item.actionLabel)}</span>
                <span class="triage-actor">${escapeHtml(item.actor)}</span>
              </div>
              <div class="triage-item-summary">${escapeHtml(item.summary)}</div>
              <div class="triage-item-actions">${draftControl}${undoControl}</div>
            </li>`;
          })
          .join('')}</ul>`;

  const rulesHtml =
    model.ruleItems.length === 0
      ? '<p class="triage-empty">No rules yet.</p>'
      : `<ul class="triage-list" data-section="rules">${model.ruleItems
          .map((rule) => {
            const toggleLabel = rule.enabled ? 'Disable' : 'Enable';
            return `<li class="triage-item" data-rule-id="${escapeHtml(rule.id)}" data-enabled="${rule.enabled}">
              <div class="triage-item-head">
                <strong class="triage-rule-name">${escapeHtml(rule.name)}</strong>
                <span class="triage-badge ${rule.enabled ? 'tone-success' : 'tone-neutral'}">${rule.enabled ? 'Active' : 'Paused'}</span>
              </div>
              <div class="triage-rule-meta">${escapeHtml(rule.scopeLabel)} · ${escapeHtml(rule.matchSummary)}</div>
              <div class="triage-rule-actions-desc">${escapeHtml(rule.actionsSummary)} (${rule.runCount} runs)</div>
              <div class="triage-item-actions">
                <button type="button" class="triage-btn" data-triage-action="toggle_rule" data-rule-id="${escapeHtml(rule.id)}" data-next-enabled="${!rule.enabled}">${toggleLabel}</button>
                <button type="button" class="triage-btn tone-danger" data-triage-action="delete_rule" data-rule-id="${escapeHtml(rule.id)}">Delete</button>
              </div>
            </li>`;
          })
          .join('')}</ul>`;

  const permsHtml =
    model.permissionItems.length === 0
      ? '<p class="triage-empty">No mail accounts connected.</p>'
      : `<ul class="triage-list" data-section="permissions">${model.permissionItems
          .map(
            (perm) => `<li class="triage-item" data-account-id="${escapeHtml(perm.accountId)}" data-send-mode="${escapeHtml(perm.mode)}">
              <div class="triage-item-head">
                <strong>${escapeHtml(perm.displayName)}</strong>
                <span class="triage-badge tone-${escapeHtml(perm.badge.tone)}">${escapeHtml(perm.badge.label)}</span>
              </div>
              <div class="triage-rule-meta">${escapeHtml(perm.badge.detail)}</div>
              ${(() => {
                const cmd =
                  perm.mode === 'kernel_managed_unknown' || perm.grantDataAvailable === false
                    ? perm.commands.list
                    : perm.canSendAutonomously
                      ? perm.commands.revoke
                      : perm.commands.grant;
                return cmd ? `<code class="triage-cmd">${escapeHtml(cmd)}</code>` : '';
              })()}
            </li>`,
          )
          .join('')}</ul>`;

  return `<aside class="triage-drawer${model.open ? ' open' : ' collapsed'}" data-open="${model.open}" aria-label="Agents and rules">
    <header class="triage-header">
      <div class="triage-title">
        <strong>Agents and rules</strong>
        <span class="triage-pill">${model.counts.activeRules} rules · ${model.counts.activity} actions</span>
      </div>
      <button type="button" class="triage-btn" data-triage-action="toggle_drawer" aria-expanded="${model.open}">${model.open ? 'Close' : 'Open'}</button>
    </header>
    <div class="triage-body">
      <section class="triage-section" aria-label="Recent agent actions">
        <h3>What agents did</h3>
        ${activityHtml}
      </section>
      <section class="triage-section" aria-label="Standing rules">
        <h3>Rules for incoming mail</h3>
        ${rulesHtml}
      </section>
      <section class="triage-section" aria-label="Send permissions">
        <h3>Sending without asking</h3>
        ${permsHtml}
      </section>
    </div>
  </aside>`;
}

/**
 * Interactive controller for the collapsible M5 Triage / Agent Activity Drawer.
 * Works both with a live DOM container and headlessly via programmatic methods.
 */
export function createTriageDrawerView({
  containerEl = null,
  callBackend,
  onOpenDraft = null,
  onToast = null,
  initialOpen = false,
} = {}) {
  let state = {
    open: Boolean(initialOpen),
    activeTab: 'activity',
    activity: [],
    rules: [],
    sendPermissions: [],
  };

  function getModel() {
    return buildTriageDrawerModel(state);
  }

  function render() {
    const model = getModel();
    const html = renderTriageDrawerHtml(model);
    if (containerEl) {
      containerEl.innerHTML = html;
    }
    return { model, html };
  }

  function setData({ activity, rules, sendPermissions } = {}) {
    if (Array.isArray(activity)) state.activity = activity;
    if (Array.isArray(rules)) state.rules = rules;
    if (Array.isArray(sendPermissions)) state.sendPermissions = sendPermissions;
    return render();
  }

  function setOpen(nextOpen) {
    state.open = Boolean(nextOpen);
    return render();
  }

  function toggleOpen() {
    return setOpen(!state.open);
  }

  async function refresh() {
    if (typeof callBackend !== 'function') return render();
    const [actRes, rulesRes, permRes] = await Promise.all([
      callBackend('mail_activity_log', { limit: 50 }).catch(() => ({ entries: [] })),
      callBackend('mail_rules_list', {}).catch(() => ({ rules: [] })),
      callBackend('mail_send_permission_status', {}).catch(() => ({ accounts: [] })),
    ]);
    state.activity = actRes?.entries ?? [];
    state.rules = rulesRes?.rules ?? [];
    state.sendPermissions = permRes?.accounts ?? [];
    return render();
  }

  async function handleUndo(undoToken) {
    if (!undoToken) return { undone: false };
    const res = await callBackend('mail_undo', { undoToken });
    if (!res?.undone) {
      onToast?.('Could not undo action (already reverted or unavailable)');
      return { undone: false, undoToken, result: res };
    }
    const ts = Date.now();
    state.activity = state.activity.map((entry) =>
      entry.undoToken === undoToken ? { ...entry, undoneAtMs: ts } : entry,
    );
    onToast?.('Undone');
    render();
    return { undone: true, undoToken, result: res };
  }

  async function handleToggleRule(ruleId, nextEnabled) {
    const existing = state.rules.find((r) => r.id === ruleId);
    if (!existing) throw new Error(`Standing rule not found: ${ruleId}`);
    // Send strictly the schema-allowed `mail_rule_save` fields (never runCount/createdAtMs/etc.).
    const payload = {
      id: existing.id,
      ...(existing.accountId ? { accountId: existing.accountId } : {}),
      name: existing.name,
      enabled: Boolean(nextEnabled),
      match: existing.match,
      actions: existing.actions,
    };
    const res = await callBackend('mail_rule_save', payload);
    const updated = res?.rule || { ...existing, enabled: Boolean(nextEnabled) };
    state.rules = state.rules.map((r) => (r.id === ruleId ? updated : r));
    onToast?.(`Rule "${updated.name}" ${updated.enabled ? 'enabled' : 'paused'}`);
    render();
    return updated;
  }

  async function handleDeleteRule(ruleId) {
    const existing = state.rules.find((r) => r.id === ruleId);
    const res = await callBackend('mail_rule_delete', { ruleId });
    state.rules = state.rules.filter((r) => r.id !== ruleId);
    onToast?.(existing ? `Deleted rule "${existing.name}"` : 'Deleted rule');
    render();
    return res;
  }

  async function handleActionEvent({ action, undoToken, ruleId, nextEnabled, draftId }) {
    switch (action) {
      case 'toggle_drawer':
        return toggleOpen();
      case 'undo':
        return handleUndo(undoToken);
      case 'toggle_rule':
        return handleToggleRule(ruleId, nextEnabled === true || nextEnabled === 'true');
      case 'delete_rule':
        return handleDeleteRule(ruleId);
      case 'open_draft':
        if (typeof onOpenDraft === 'function' && draftId) {
          await onOpenDraft(draftId);
        }
        return { openedDraftId: draftId };
      default:
        return null;
    }
  }

  let clickCleanup = null;
  if (containerEl && typeof containerEl.addEventListener === 'function') {
    const onClick = (ev) => {
      const btn = ev.target?.closest?.('button[data-triage-action]');
      if (!btn) return;
      void handleActionEvent({
        action: btn.dataset.triageAction,
        undoToken: btn.dataset.undoToken,
        ruleId: btn.dataset.ruleId,
        nextEnabled: btn.dataset.nextEnabled,
        draftId: btn.dataset.draftId,
      }).catch((err) => {
        onToast?.(`Triage action failed: ${err?.message || 'unknown error'}`);
      });
    };
    containerEl.addEventListener('click', onClick);
    clickCleanup = () => containerEl.removeEventListener('click', onClick);
  }

  return {
    getModel,
    isOpen: () => state.open,
    render,
    setData,
    setOpen,
    toggleOpen,
    refresh,
    handleUndo,
    handleToggleRule,
    handleDeleteRule,
    handleActionEvent,
    destroy() {
      clickCleanup?.();
    },
  };
}
