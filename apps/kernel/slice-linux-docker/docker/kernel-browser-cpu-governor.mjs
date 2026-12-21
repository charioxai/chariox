// Row 871: CPU-bound FPS fallback across multiple watched Browser views.
// Normal load: every watched view runs at full native rate (0 ms cap).
// Only when aggregate encode duty cycle exceeds the CPU-bound threshold across
// 2+ active unparked views do unfocused views step down to a lower fps while
// the focused view keeps full rate.

const WINDOW_MS = 1000;
const ENTER_DUTY = 0.75;
const EXIT_DUTY = 0.50;
const SEVERE_DUTY = 0.95;
const UNFOCUSED_INTERVAL_MS = 100; // 10 fps under moderate CPU pressure
const SEVERE_UNFOCUSED_INTERVAL_MS = 167; // ~6 fps under severe CPU pressure

export class DisplayCpuGovernor {
  constructor({ now = () => performance.now() } = {}) {
    this.now = now;
    this.streams = new Map();
    this.samples = [];
    this.cpuBound = false;
    this.lastDuty = 0;
  }

  register(id, { focused = true, parked = false, suspended = false } = {}) {
    this.streams.set(id, { focused: Boolean(focused), parked: Boolean(parked), suspended: Boolean(suspended) });
  }

  unregister(id) {
    this.streams.delete(id);
    if (this.activeCount() <= 1) {
      this.cpuBound = false;
      this.lastDuty = 0;
    }
  }

  setFocused(id, focused) {
    const entry = this.streams.get(id);
    if (entry) entry.focused = Boolean(focused);
  }

  setParked(id, parked) {
    const entry = this.streams.get(id);
    if (entry) entry.parked = Boolean(parked);
    if (this.activeCount() <= 1) {
      this.cpuBound = false;
    }
  }

  setSuspended(id, suspended) {
    const entry = this.streams.get(id);
    if (entry) entry.suspended = Boolean(suspended);
    if (this.activeCount() <= 1) {
      this.cpuBound = false;
    }
  }

  rename(oldId, newId) {
    if (oldId === newId) return;
    const entry = this.streams.get(oldId);
    if (!entry) return;
    this.streams.delete(oldId);
    this.streams.set(newId, entry);
  }

  activeCount() {
    let n = 0;
    for (const entry of this.streams.values()) {
      if (!entry.parked && !entry.suspended) n++;
    }
    return n;
  }

  prune(at) {
    const cutoff = at - WINDOW_MS;
    while (this.samples.length && this.samples[0].at < cutoff) {
      this.samples.shift();
    }
  }

  noteEncode(durationMs, at = this.now()) {
    if (!Number.isFinite(durationMs) || durationMs < 0) return;
    this.samples.push({ at, durationMs });
    this.prune(at);
    const totalMs = this.samples.reduce((sum, s) => sum + s.durationMs, 0);
    this.lastDuty = totalMs / WINDOW_MS;
    if (this.activeCount() <= 1) {
      this.cpuBound = false;
      return;
    }
    if (!this.cpuBound && this.lastDuty >= ENTER_DUTY) {
      this.cpuBound = true;
    } else if (this.cpuBound && this.lastDuty <= EXIT_DUTY) {
      this.cpuBound = false;
    }
  }

  /** Minimum interval (ms) between encodes for `id`; 0 means full native rate. */
  minIntervalMs(id, at = this.now()) {
    this.prune(at);
    if (this.activeCount() <= 1) {
      this.cpuBound = false;
      return 0;
    }
    const totalMs = this.samples.reduce((sum, s) => sum + s.durationMs, 0);
    this.lastDuty = totalMs / WINDOW_MS;
    if (this.cpuBound && this.lastDuty <= EXIT_DUTY) {
      this.cpuBound = false;
    }
    if (!this.cpuBound) return 0;
    const entry = this.streams.get(id);
    if (!entry || entry.focused || entry.parked || entry.suspended) return 0;
    return this.lastDuty >= SEVERE_DUTY ? SEVERE_UNFOCUSED_INTERVAL_MS : UNFOCUSED_INTERVAL_MS;
  }
}
