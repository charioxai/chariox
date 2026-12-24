// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

// Row 2099, local protocol 1093: on the live video a person's key goes down when the finger does and up when the finger
// does, repeats while it rests as the person's own keyboard repeats, and Shift, Control, Alt and Meta are keys of their
// own. The way down is an ordinary key input with every check of one; here the host remembers what is down and how to let
// it go. Everything that may come before the person's own release (the line breaks, the viewer closes or loses the focus,
// the page or Tab changes, control goes to someone else) lets go by `end`: only the way up, so no letter is typed.

import { popupActionId } from './kernel-browser-popup-evidence.mjs';

export const STROKE_KINDS = ['down', 'hold', 'up', 'cancel'];
/** The viewer says `hold` every second while keys are down: this long without a word, and the line is broken. */
export const STROKE_SILENCE_MS = 3000;
const LIMIT = 16;
const FOCUS_MS = 100;

const MODIFIER_KEYS = { Shift: 16, Control: 17, Alt: 18, Meta: 91 };
export const isModifierKey = key => Object.hasOwn(MODIFIER_KEYS, key);

export const validStroke = input => STROKE_KINDS.includes(input?.phase) && Number.isSafeInteger(input.press) && input.press > 0 && (input.phase !== 'down' ||
  typeof input.key === 'string' && /^[A-Za-z0-9]{0,24}$/.test(input.code ?? '') && Number.isInteger(input.key_code ?? 0) && (input.key_code ?? 0) >= 0 && (input.key_code ?? 0) <= 255);

/** The way down as the key input it is; `stroke` marks that its way up comes later. */
export const strokeAsKey = ({ press, key, code = '', key_code = 0, modifiers = 0, repeat = false }) => ({ kind: 'key', key, modifiers, stroke: { press, code, key_code, repeat } });

/** What CDP needs to know of this key beyond its name and modifiers: the person's own key, on whatever layout. */
export function strokeKey(key, input) {
  const { code, key_code } = input.stroke, side = isModifierKey(input.key) ? /Left$/.test(code) ? 1 : /Right$/.test(code) ? 2 : 0 : 0;
  return { ...key, modifiers: input.modifiers ?? 0, ...(code ? { code } : isModifierKey(input.key) ? { code: `${input.key}Left` } : {}),
    windowsVirtualKeyCode: MODIFIER_KEYS[input.key] ?? (key_code || key.windowsVirtualKeyCode),
    ...(side ? { location: side } : /^Numpad/.test(code) ? { isKeypad: true, location: 3 } : {}) };
}

// The way up of Space presses the button that has the focus. When nobody let go of it, the page hears it as Space only
// where it presses nothing; a frame of its own cannot be asked and counts as a button.
const SPACE_IS_FREE = `(()=>{let e=document.activeElement;while(e&&e.shadowRoot&&e.shadowRoot.activeElement)e=e.shadowRoot.activeElement;return !e||!(e.closest('iframe,frame,object,embed,button,summary,select,a,[role],[onclick],[onkeyup]')||e.matches('input:not([type=text],[type=search],[type=email],[type=url],[type=tel],[type=password],[type=number])'))})()`;

export class HeldKeys {
  /** `ask(entry, expression)` reads in the pressed page, `event(name)` counts why a key was let go. */
  constructor({ ask = async () => false, event = () => {}, silenceMs = STROKE_SILENCE_MS } = {}) {
    Object.assign(this, { ask, event, silenceMs });
    this.entries = new Set();
  }

  find(scope, tab_id, press) { for (const entry of this.entries) if (entry.scope === scope && entry.tab_id === tab_id && entry.press === press) return entry; return null; }

  /** The key is on its way down. `up(key)` sends one way up on the same connection, behind the way down. */
  start({ scope, tab, stream = null, press, key, up }) {
    const known = this.find(scope, tab.tab_id, press);
    if (known) { this.touch(scope, tab.tab_id); return known; }
    if (this.entries.size >= LIMIT) { const [oldest] = this.entries; void this.end([oldest], 'limit'); }
    const { text, unmodifiedText, autoRepeat, type, ...bare } = key;
    const entry = { scope, tab_id: tab.tab_id, target_id: tab.target_id, document_id: tab.document_id, stream, press, key: bare, up, timer: null };
    this.entries.add(entry);
    this.touch(scope, tab.tab_id);
    return entry;
  }

  /** The line of this viewer stands. */
  touch(scope, tab_id) {
    for (const entry of this.entries) {
      if (entry.scope !== scope || entry.tab_id !== tab_id) continue;
      clearTimeout(entry.timer);
      entry.timer = setTimeout(() => { void this.end([entry], 'silent'); }, this.silenceMs);
      entry.timer.unref?.();
    }
  }

  /** Whoever takes an entry owns its one way up. */
  take(entry) { clearTimeout(entry.timer); return this.entries.delete(entry); }

  /** The person's own release: the page's answer to it. */
  release(entry, modifiers) { return this.take(entry) ? entry.up({ ...entry.key, modifiers }) : Promise.resolve(); }

  /** Lets go because of something other than the person's release. Never throws; twice is once. */
  async end(entries, reason) {
    const taken = entries.filter(entry => this.take(entry));
    await Promise.all(taken.map(async entry => {
      this.event(`key_let_go ${reason}`);
      let key = { ...entry.key, modifiers: 0 };
      if (key.key === ' ') {
        let timer;
        const free = await Promise.race([Promise.resolve().then(() => this.ask(entry, SPACE_IS_FREE)).catch(() => false), new Promise(resolve => { timer = setTimeout(resolve, FOCUS_MS, false); })]);
        clearTimeout(timer);
        if (free !== true) key = { key: 'Unidentified', code: '', modifiers: 0 };
      }
      try { await entry.up(key); } catch { /* a page that is gone holds no key */ }
    }));
    return taken.length > 0;
  }

  endIf(matches, reason) { return this.entries.size ? this.end([...this.entries].filter(matches), reason) : Promise.resolve(false); }
}

// Space presses its button on the way up, which may open a window like a click. No other way up is waited for: Chrome keeps
// the order, and the next key does not wait for a page that answers late.
async function letUp(host, command, entry) {
  const held = host.heldKeys, modifiers = command.input.modifiers ?? 0, tab = host.tabs.get(command.tab_id);
  if (entry.key.key !== ' ' || !tab) { held.release(entry, modifiers).catch(() => {}); return; }
  await host.popupEvidence.capture(host.browser, tab, popupActionId(command), async beginDispatch => {
    const ended = beginDispatch();
    try { await held.release(entry, modifiers); } finally { ended?.(); }
  });
  const timer = setTimeout(() => { void host.reconcile().catch(() => {}); }, 25); timer.unref?.();
}

/**
 * What follows a key's way down, or `null` for a way down, which is an input of its own. A key that something else has let
 * go is not held any more: its repeats, its `hold` and its way up do nothing.
 */
export async function followStroke(host, command, scope) {
  const input = command.input, held = host.heldKeys;
  if (!validStroke(input)) throw new Error('MD-2: unsupported key');
  const entry = held.find(scope, command.tab_id, input.press), now = host.tabs.get(command.tab_id)?.document_id;
  if (input.phase === 'down' && !input.repeat) { if (entry) await held.end([entry], 'second'); return null; }
  if (entry && now !== entry.document_id) await held.end([entry], 'page');
  else if (entry && input.phase === 'down') { held.touch(scope, command.tab_id); return null; }
  else if (entry && input.phase === 'up') await letUp(host, command, entry);
  else if (entry && input.phase === 'cancel') await held.end([entry], 'viewer');
  held.touch(scope, command.tab_id);
  return host.observe(host.tabState(), null, scope);
}
