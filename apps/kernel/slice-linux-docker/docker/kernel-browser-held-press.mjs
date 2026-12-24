// SPDX-License-Identifier: AGPL-3.0-only

// Row 1448, local protocol 1093: on the live video a person's button goes down when the finger does and up when the finger
// does, so a long press, a slider and a drag work as on the person's own screen. Between the two this host holds the
// button, one at a time. The person's own release ends it. Everything else that may come first (the line breaks, the
// viewer closes, the page or Tab changes, control goes to someone else, the window loses its focus, a second press) ends
// it by `end`: the native worker lets go away from the place, so nothing is pressed, sent or bought by an accident. An
// `up` that comes later finds nothing held and does nothing.
//
// A press the native display does not take (another window covers the place, the Tab is not in front) is not held: the
// host keeps where it went down and makes the ordinary click or drag of it at the release.

export const PRESS_KINDS = ['down', 'move', 'hold', 'up', 'cancel'];
/** The viewer repeats `hold` every second while the finger rests: this long without a word, and the line is broken. */
export const PRESS_SILENCE_MS = 3000;
/** How long the page may take to be told that the click of a forced release is not one. */
const SWALLOW_MS = 100;
export const DRAG_PX = 5;

const place = value => Number.isSafeInteger(value) && value >= 0 && value <= 1_000_000;
export const validPress = input => PRESS_KINDS.includes(input?.phase) && Number.isSafeInteger(input.press) && input.press > 0 && place(input.x) && place(input.y);

// A page that captured the pointer gets a click on the captured element wherever the button is let go. The page is told
// first; it is only one more care, so a page that does not answer never delays the release.
const SWALLOW = `(()=>{const stop=e=>{e.stopImmediatePropagation();e.preventDefault()};addEventListener('click',stop,{capture:true,once:true});setTimeout(()=>removeEventListener('click',stop,true),400)})()`;

export class HeldPress {
  /** `tell(entry, expression)` runs a script in the pressed page, `event(name)` counts why a press ended. */
  constructor({ tell = async () => {}, event = () => {}, silenceMs = PRESS_SILENCE_MS } = {}) {
    Object.assign(this, { tell, event, silenceMs });
    this.entry = null;
  }

  is(scope, tabId, input) {
    const entry = this.entry;
    return entry !== null && entry.scope === scope && entry.tab_id === tabId && entry.press === input.press;
  }

  /** The button is down now. `source` is null for a press the native display did not take. */
  start({ scope, tab, input, source, stream = null }) {
    this.entry = { scope, tab_id: tab.tab_id, target_id: tab.target_id, document_id: tab.document_id, stream, press: input.press, source, x: input.x, y: input.y, to_x: input.x, to_y: input.y, moved: false, timer: null };
    this.touch();
  }

  touch() {
    const entry = this.entry;
    if (!entry) return;
    clearTimeout(entry.timer);
    entry.timer = setTimeout(() => { if (this.entry === entry) void this.end('silent'); }, this.silenceMs);
    entry.timer.unref?.();
  }

  move(input) {
    const entry = this.entry;
    this.touch();
    entry.to_x = input.x; entry.to_y = input.y;
    if (Math.hypot(input.x - entry.x, input.y - entry.y) >= DRAG_PX) entry.moved = true;
    // Not waited for: the worker takes the moves and the release in the order they are written.
    if (entry.source) Promise.resolve(entry.source.press('move', input.x, input.y)).catch(() => {});
  }

  /** The person's release. Whoever takes the entry owns its one end. */
  take() {
    const entry = this.entry;
    if (entry) { clearTimeout(entry.timer); this.entry = null; }
    return entry;
  }

  /** The ordinary click or drag of a press that was never held did not reach the page yet: its release may try again. */
  giveBack(entry) { this.entry ??= entry; }

  /** Lets go because of something other than the person's release. Never throws; twice is once. */
  async end(reason) {
    const entry = this.take();
    if (!entry) return false;
    this.event(`press_let_go ${reason}`);
    if (!entry.source) return true;
    let timer;
    await Promise.race([Promise.resolve().then(() => this.tell(entry, SWALLOW)).catch(() => {}), new Promise(resolve => { timer = setTimeout(resolve, SWALLOW_MS); })]);
    clearTimeout(timer);
    try { await entry.source.press('cancel', entry.to_x, entry.to_y); } catch { /* a worker that ended let go itself */ }
    return true;
  }

  endIf(matches, reason) { return this.entry && matches(this.entry) ? this.end(reason) : Promise.resolve(false); }
}

/** What an ordinary press at `down` and `up` is, for a button that was never held. */
export const pressAsWhole = (entry, input) => entry.moved || Math.hypot(input.x - entry.x, input.y - entry.y) >= DRAG_PX
  ? { kind: 'drag', x: entry.x, y: entry.y, to_x: input.x, to_y: input.y }
  : { kind: 'click', x: entry.x, y: entry.y };
