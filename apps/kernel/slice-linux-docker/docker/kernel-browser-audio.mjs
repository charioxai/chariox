// Row 1347: per-tab remote browser audio hub (Opus frames captured via the
// kernel's pinned tab-groups component extension, ref-counted per target).
import { randomUUID } from "node:crypto";
import { UserDomainRefusal } from "./kernel-browser-refusal.mjs";

export const AUDIO_CODEC = "opus";
export const AUDIO_SAMPLE_RATE_HZ = 48_000;
export const AUDIO_CHANNELS = 2;
export const AUDIO_FRAME_DURATION_US = 20_000;
export const AUDIO_BITRATE_BPS = 64_000;
export const MAX_AUDIO_SUBSCRIPTIONS = 8;
export const MAX_BUFFERED_AUDIO_FRAMES = 64;
export const MAX_AUDIO_BATCH_FRAMES = 16;
export const MAX_AUDIO_WAIT_MS = 10_000;
const MAX_FRAME_BASE64_BYTES = 16_384;
const MAX_RETAINED_ENDED_SUBSCRIPTIONS = MAX_AUDIO_SUBSCRIPTIONS * 2;

function audioRefusal(code, message) {
  return Object.assign(new Error(message), { code });
}

function validAudioFrame(event) {
  if (!event || event.op !== "frame" || typeof event.target !== "string" || !event.target) return null;
  if (event.codec !== undefined && event.codec !== AUDIO_CODEC) return null;
  if (typeof event.data_base64 !== "string" || !event.data_base64 || event.data_base64.length > MAX_FRAME_BASE64_BYTES) return null;
  const seq = Number.isSafeInteger(event.seq) && event.seq >= 0 ? event.seq : 0;
  const timestamp_us = Number.isSafeInteger(event.timestamp_us) && event.timestamp_us >= 0 ? event.timestamp_us : 0;
  const duration_us = Number.isSafeInteger(event.duration_us) && event.duration_us > 0 && event.duration_us <= 120_000
    ? event.duration_us
    : AUDIO_FRAME_DURATION_US;
  const sample_rate_hz = Number.isSafeInteger(event.sample_rate_hz) && event.sample_rate_hz > 0
    ? event.sample_rate_hz
    : AUDIO_SAMPLE_RATE_HZ;
  const channels = Number.isSafeInteger(event.channels) && event.channels >= 1 && event.channels <= 2
    ? event.channels
    : AUDIO_CHANNELS;
  return {
    seq,
    timestamp_us,
    duration_us,
    codec: AUDIO_CODEC,
    sample_rate_hz,
    channels,
    data_base64: event.data_base64,
  };
}

export class BrowserAudioHub {
  constructor({ startCapture, stopCapture } = {}) {
    this.startCapture = startCapture;
    this.stopCapture = stopCapture;
    this.subscriptions = new Map(); // subscription_id -> entry
    this.byTarget = new Map(); // target_id -> { ids: Set<string>, starting: Promise|null, meta: object|null }
  }

  get size() {
    return this.subscriptions.size;
  }

  hasTab(tabId) {
    for (const entry of this.subscriptions.values()) {
      if (entry.tab_id === tabId && !entry.ended) return true;
    }
    return false;
  }

  activeCount() {
    let count = 0;
    for (const entry of this.subscriptions.values()) {
      if (!entry.ended) count += 1;
    }
    return count;
  }

  pruneEnded() {
    let ended = 0;
    for (const entry of this.subscriptions.values()) {
      if (entry.ended) ended += 1;
    }
    if (ended <= MAX_RETAINED_ENDED_SUBSCRIPTIONS) return;
    for (const [id, entry] of this.subscriptions) {
      if (!entry.ended) continue;
      this.subscriptions.delete(id);
      ended -= 1;
      if (ended <= MAX_RETAINED_ENDED_SUBSCRIPTIONS) break;
    }
  }

  async subscribe({ tab_id, target_id, generation }) {
    if (typeof tab_id !== "string" || !tab_id || typeof target_id !== "string" || !target_id || !Number.isSafeInteger(generation) || generation < 1) {
      throw audioRefusal("invalid_request", "invalid browser audio subscription");
    }
    this.pruneEnded();
    if (this.activeCount() >= MAX_AUDIO_SUBSCRIPTIONS) {
      throw audioRefusal("browser_audio_limit", "too many browser audio subscriptions");
    }
    if (typeof this.startCapture !== "function") {
      throw audioRefusal("browser_audio_unavailable", "browser audio capture unavailable");
    }

    const subscription_id = `host-audio-${randomUUID()}`;
    let group = this.byTarget.get(target_id);
    const createdGroup = !group;
    if (!group) {
      group = { ids: new Set(), starting: null, started: false, stopped: false, meta: null };
      this.byTarget.set(target_id, group);
    }

    const entry = {
      subscription_id,
      tab_id,
      target_id,
      generation,
      frames: [],
      dropped: 0,
      ended: false,
      reason: null,
      waiters: new Set(),
    };
    this.subscriptions.set(subscription_id, entry);
    group.ids.add(subscription_id);

    try {
      if (createdGroup) {
        group.starting = Promise.resolve()
          .then(() => this.startCapture(target_id))
          .then(meta => {
            group.started = true;
            group.starting = null;
            return meta;
          }, error => {
            group.starting = null;
            throw error;
          });
      }
      const meta = group.starting ? await group.starting : group.meta;
      // Guard against retirement/unsubscribe while startCapture was awaiting.
      if (!this.subscriptions.has(subscription_id) || entry.ended || this.byTarget.get(target_id) !== group) {
        throw new UserDomainRefusal("stale_reference", "audio_subscription_closed");
      }
      group.meta = meta && typeof meta === "object" ? meta : {
        codec: AUDIO_CODEC,
        sample_rate_hz: AUDIO_SAMPLE_RATE_HZ,
        channels: AUDIO_CHANNELS,
        frame_duration_us: AUDIO_FRAME_DURATION_US,
      };
      return {
        subscription_id,
        tab_id,
        generation,
        codec: group.meta.codec ?? AUDIO_CODEC,
        sample_rate_hz: group.meta.sample_rate_hz ?? AUDIO_SAMPLE_RATE_HZ,
        channels: group.meta.channels ?? AUDIO_CHANNELS,
        frame_duration_us: group.meta.frame_duration_us ?? AUDIO_FRAME_DURATION_US,
      };
    } catch (error) {
      this.subscriptions.delete(subscription_id);
      group.ids.delete(subscription_id);
      const current = this.byTarget.get(target_id) === group;
      if (group.ids.size === 0 && current) {
        this.byTarget.delete(target_id);
      }
      if (group.started && !group.stopped && (group.ids.size === 0 || !current)) {
        group.stopped = true;
        if (!this.byTarget.has(target_id)) {
          await Promise.resolve(this.stopCapture?.(target_id)).catch(() => {});
        }
      }
      throw error;
    }
  }

  onCaptureEvent(event) {
    if (!event || typeof event !== "object" || typeof event.target !== "string") return;
    if (event.op === "ended") {
      this.retireTarget(event.target, typeof event.reason === "string" && event.reason ? event.reason : "capture_ended", { notifyStop: false });
      return;
    }
    const frame = validAudioFrame(event);
    if (!frame) return;
    const group = this.byTarget.get(event.target);
    if (!group) return;
    for (const id of group.ids) {
      const entry = this.subscriptions.get(id);
      if (!entry || entry.ended) continue;
      if (entry.frames.length >= MAX_BUFFERED_AUDIO_FRAMES) {
        entry.frames.shift();
        entry.dropped += 1;
      }
      entry.frames.push(frame);
      this.wake(entry);
    }
  }

  async next({ subscription_id, wait_ms = 5_000 } = {}, signal) {
    if (typeof subscription_id !== "string" || !subscription_id) {
      throw audioRefusal("invalid_request", "missing audio subscription_id");
    }
    const entry = this.subscriptions.get(subscription_id);
    if (!entry) {
      throw new UserDomainRefusal("stale_reference", "audio_subscription_closed");
    }
    const waitMs = Math.min(Math.max(Number.isFinite(Number(wait_ms)) ? Math.floor(Number(wait_ms)) : 0, 0), MAX_AUDIO_WAIT_MS);
    if (entry.frames.length === 0 && !entry.ended && waitMs > 0) {
      await new Promise((resolve, reject) => {
        if (signal?.aborted) {
          reject(Object.assign(new Error("browser audio wait cancelled"), { code: "browser_action_cancelled" }));
          return;
        }
        const finish = (err) => {
          clearTimeout(timer);
          entry.waiters.delete(onWake);
          signal?.removeEventListener?.("abort", onAbort);
          if (err) reject(err);
          else resolve();
        };
        const onWake = () => finish(null);
        const onAbort = () => finish(Object.assign(new Error("browser audio wait cancelled"), { code: "browser_action_cancelled" }));
        const timer = setTimeout(() => finish(null), waitMs);
        timer.unref?.();
        entry.waiters.add(onWake);
        signal?.addEventListener?.("abort", onAbort, { once: true });
      });
    }
    const frames = entry.frames.splice(0, MAX_AUDIO_BATCH_FRAMES);
    const dropped = entry.dropped;
    entry.dropped = 0;
    const ended = entry.ended && entry.frames.length === 0;
    const reason = ended ? entry.reason : null;
    if (ended) {
      this.subscriptions.delete(subscription_id);
    }
    return { frames, dropped, ended, ...(reason ? { reason } : {}) };
  }

  async unsubscribe(subscription_id) {
    const entry = this.subscriptions.get(subscription_id);
    if (!entry) return false;
    entry.ended = true;
    entry.reason ??= "unsubscribed";
    entry.frames.length = 0;
    this.subscriptions.delete(subscription_id);
    this.wake(entry);
    const group = this.byTarget.get(entry.target_id);
    if (group) {
      group.ids.delete(subscription_id);
      if (group.ids.size === 0) {
        this.byTarget.delete(entry.target_id);
        if (group.started && !group.stopped) {
          group.stopped = true;
          await Promise.resolve(this.stopCapture?.(entry.target_id)).catch(() => {});
        }
      }
    }
    return true;
  }

  retireTarget(target_id, reason = "tab_closed", { notifyStop = true } = {}) {
    const group = this.byTarget.get(target_id);
    if (!group) return Promise.resolve();
    this.byTarget.delete(target_id);
    for (const id of group.ids) {
      const entry = this.subscriptions.get(id);
      if (!entry) continue;
      entry.ended = true;
      entry.reason ??= reason;
      this.wake(entry);
    }
    this.pruneEnded();
    if (!notifyStop || !group.started || group.stopped) return Promise.resolve();
    group.stopped = true;
    return Promise.resolve(this.stopCapture?.(target_id)).catch(() => {});
  }

  async retireAll(reason = "browser_stopped") {
    const targets = [...this.byTarget.keys()];
    await Promise.all(targets.map(target => this.retireTarget(target, reason)));
    for (const entry of this.subscriptions.values()) {
      entry.ended = true;
      entry.reason ??= reason;
      this.wake(entry);
    }
  }

  wake(entry) {
    for (const notify of [...entry.waiters]) notify();
  }
}
