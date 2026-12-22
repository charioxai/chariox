// Saved-card checkout commits use the owner's fill approval once. Kept in the
// kernel's browser state so a lost reply or controller restart cannot pay twice.
import { AgentToolRefusal } from './kernel-browser-refusal.mjs';
import { open, readFile } from 'node:fs/promises';
import path from 'node:path';
import { BrowserActionError } from './browser-controller-actions.mjs';
import { topLevelNodeId, withLiveNode } from './kernel-browser-node-ref.mjs';

export class PaymentActions {
  constructor(root) { this.root = root; this.tabs = new Map(); this.sent = new Set(); this.loaded = null; }
  async load() {
    if (!this.loaded) {
      const loading = readFile(path.join(this.root, 'payment-submissions.jsonl'), 'utf8').then(text => {
        for (const line of text.split('\n').filter(Boolean)) this.sent.add(JSON.parse(line));
      }, error => { if (error.code !== 'ENOENT') throw error; });
      this.loaded = loading;
      loading.catch(() => { if (this.loaded === loading) this.loaded = null; });
    }
    await this.loaded;
  }
  async reserve(id) {
    // Two tabs can race on one approval; reserve in memory before the first await.
    if (this.sent.has(id)) throw new AgentToolRefusal('payment_already_sent');
    this.sent.add(id);
    const file = await open(path.join(this.root, 'payment-submissions.jsonl'), 'a', 0o600);
    try { await file.writeFile(JSON.stringify(id) + '\n'); await file.sync(); }
    finally { await file.close(); }
    const directory = await open(this.root, 'r');
    try { await directory.sync(); } finally { await directory.close(); }
  }
  register(tab, approval) {
    let tabOrigin = null;
    try { tabOrigin = new URL(tab?.url).origin; } catch { /* Invalid URL falls through to typed refusal. */ }
    if (!approval || typeof approval.id !== 'string' || typeof approval.origin !== 'string' ||
        !Number.isSafeInteger(approval.expires_at_ms) || tabOrigin !== approval.origin) {
      throw new AgentToolRefusal('payment_approval_required');
    }
    this.tabs.set(tab.tab_id, { ...approval });
  }
  async beforeInput(browser, tab, command) {
    const saved = this.tabs.get(tab.tab_id), input = command.input;
    if (!saved || !(command._agent_input || String(command.observed_by).startsWith('agent:')) ||
        !(input?.kind === 'click' || input?.kind === 'key' && ['Enter', 'Space', ' '].includes(input.key))) return;
    const target = await browser.paymentInputTarget(tab, input);
    if (target.document_id !== tab.document_id) throw new BrowserActionError('stale_document_reference', 'The checkout changed. Observe it again.');
    if (!target.payment) return;
    await this.load();
    if (this.sent.has(saved.id)) throw new AgentToolRefusal('payment_already_sent');
    if (saved.expires_at_ms <= Date.now() || saved.origin !== target.origin ||
        !command._vault_payment_approvals?.some(approval => approval.id === saved.id && approval.origin === target.origin)) {
      throw new AgentToolRefusal('payment_approval_required');
    }
    // Reserve before dispatch, including when its acknowledgement is lost.
    await this.reserve(saved.id);
  }
}

// Observe only the action's label and form semantics, never input values. Pointer
// and keyboard input resolve the actual element; snapshot refs use its backend id.
export async function paymentInputTarget(browser, tab, input) {
  const { connection, sessionId } = await browser.resolvePageTarget(tab.target_id);
  let objectId;
  if (input.target) {
    const resolved = await withLiveNode(() => connection.send('DOM.resolveNode', { backendNodeId: topLevelNodeId(input.target) }, sessionId));
    objectId = resolved.object?.objectId;
  } else {
    if (input.kind === 'click' && (!Number.isFinite(input.x) || !Number.isFinite(input.y))) {
      throw new AgentToolRefusal('payment_target_unavailable');
    }
    const expression = input.kind === 'click'
      ? `((x, y) => {
          let root = document, cx = x, cy = y, last = null;
          for (let depth = 0; depth < 32 && root; depth++) {
            const hit = root.elementFromPoint ? root.elementFromPoint(cx, cy) : null;
            if (!hit || hit === last) break;
            last = hit;
            if (hit.shadowRoot && hit.shadowRoot.elementFromPoint) {
              const inner = hit.shadowRoot.elementFromPoint(cx, cy);
              if (inner && inner !== hit) { root = hit.shadowRoot; continue; }
            }
            if (hit.localName === 'iframe') {
              let childDoc = null;
              try { childDoc = hit.contentDocument; } catch {}
              if (childDoc && childDoc.elementFromPoint) {
                const r = hit.getBoundingClientRect();
                const view = hit.ownerDocument && hit.ownerDocument.defaultView;
                const cs = view ? view.getComputedStyle(hit) : null;
                const bl = cs ? parseFloat(cs.borderLeftWidth) || 0 : 0;
                const bt = cs ? parseFloat(cs.borderTopWidth) || 0 : 0;
                const pl = cs ? parseFloat(cs.paddingLeft) || 0 : 0;
                const pt = cs ? parseFloat(cs.paddingTop) || 0 : 0;
                const sx = hit.offsetWidth > 0 && r.width > 0 ? r.width / hit.offsetWidth : 1;
                const sy = hit.offsetHeight > 0 && r.height > 0 ? r.height / hit.offsetHeight : 1;
                if (sx <= 0 || sy <= 0) break;
                cx = (cx - r.left) / sx - bl - pl;
                cy = (cy - r.top) / sy - bt - pt;
                root = childDoc;
                last = null;
                continue;
              }
            }
            return hit;
          }
          return last;
        })(${input.x}, ${input.y})`
      : `(() => {
          let el = document.activeElement;
          for (let depth = 0; depth < 32 && el; depth++) {
            if (el.shadowRoot && el.shadowRoot.activeElement && el.shadowRoot.activeElement !== el) {
              el = el.shadowRoot.activeElement;
              continue;
            }
            if (el.localName === 'iframe') {
              let inner = null;
              try { inner = el.contentDocument && el.contentDocument.activeElement; } catch {}
              if (inner && inner !== el) { el = inner; continue; }
            }
            break;
          }
          return el;
        })()`;
    const resolved = await connection.send('Runtime.evaluate', { expression }, sessionId);
    objectId = resolved.result?.objectId;
  }
  if (!objectId) throw new BrowserActionError('stale_element_reference', 'The checkout action is unavailable. Observe it again.');
  try {
    const result = await connection.send('Runtime.callFunctionOn', { objectId, functionDeclaration: `function(key) {
      const composedParent = node => node ? (node.assignedSlot || node.parentElement || (node.getRootNode && node.getRootNode().host) || null) : null;
      const composedClosest = (start, selector) => {
        for (let cur = start, depth = 0; cur && depth < 64; cur = composedParent(cur), depth++) {
          if (cur.matches && cur.matches(selector)) return cur;
        }
        return null;
      };
      const collectControls = root => {
        const out = [], stack = [root];
        let visited = 0;
        while (stack.length && visited < 500) {
          const cur = stack.pop();
          if (!cur) continue;
          visited++;
          if (cur.matches && cur.matches('button,input[type=submit],[role=button]')) out.push(cur);
          if (cur.shadowRoot) stack.push(cur.shadowRoot);
          if (cur.children) {
            for (let i = cur.children.length - 1; i >= 0; i--) stack.push(cur.children[i]);
          }
        }
        return out;
      };
      const slottedText = el => {
        if (!el || !el.querySelectorAll) return '';
        let out = '';
        for (const slot of el.querySelectorAll('slot')) {
          for (const node of slot.assignedNodes({ flatten: true })) {
            const chunk = node.innerText ?? node.textContent ?? '';
            if (chunk) out += (out ? ' ' : '') + chunk;
          }
        }
        return out.trim();
      };
      const button = composedClosest(this, 'button,input[type=submit],input[type=button],[role=button],a') || this;
      const label = element => (element.getAttribute && element.getAttribute('aria-label') || element.innerText || slottedText(element) || element.getAttribute && element.getAttribute('value') || '').trim();
      const pay = element => /^(pay(?:ment)?(?:\\s|$)|place\\s+(?:your\\s+)?order|buy(?:\\s|$)|purchase(?:\\s|$)|subscribe(?:\\s|$)|donate(?:\\s|$)|book(?:\\s|$)|(?:confirm|complete|submit)\\s+(?:payment|purchase|order))/i.test(label(element));
      const form = this.form || composedClosest(this, 'form');
      const payment = pay(button) || key === 'Enter' && !!form && collectControls(form).some(pay);
      let origin = this.ownerDocument.location.origin;
      if (origin === 'null') {
        try { origin = this.ownerDocument.defaultView.top.location.origin || origin; } catch {}
      }
      return { payment, origin };
    }`, arguments: [{ value: input.kind === 'key' ? input.key : null }], returnByValue: true }, sessionId);
    if (result.exceptionDetails || !result.result?.value || typeof result.result.value.payment !== 'boolean') throw new AgentToolRefusal('payment_target_unavailable');
    return { ...result.result.value, document_id: tab.document_id };
  } finally { await connection.send('Runtime.releaseObject', { objectId }, sessionId).catch(() => {}); }
}
