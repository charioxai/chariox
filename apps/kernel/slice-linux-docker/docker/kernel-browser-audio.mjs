// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1347: per-tab remote browser audio hub (Opus frames captured via the
// kernel's pinned tab-groups component extension, ref-counted per target).
import { randomUUID } from "node:crypto";
import { BrowserActionError } from "./browser-controller-actions.mjs";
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
export const AUDIO_SUBSCRIPTION_IDLE_MS = 30_000;
const MAX_FRAME_BASE64_BYTES = 16_384;

function validAudioFrame(event) {
  if (!event || event.op !== "frame" || typeof event.target !== "string" || !event.target) return null;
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
  if (event.codec !== undefined && event.codec !== AUDIO_CODEC) return null;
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
  constructor({ startCapture, stopCapture, setCaptureSpeaker = null, idleTimeoutMs = AUDIO_SUBSCRIPTION_IDLE_MS, now = () => Date.now() } = {}) {
    this.startCapture = startCapture;
    this.stopCapture = stopCapture;
    this.setCaptureSpeaker = typeof setCaptureSpeaker === "function" ? setCaptureSpeaker : null;
    this.idleTimeoutMs = Number.isFinite(Number(idleTimeoutMs)) && Number(idleTimeoutMs) > 0
      ? Number(idleTimeoutMs)
      : AUDIO_SUBSCRIPTION_IDLE_MS;
    this.now = typeof now === "function" ? now : () => Date.now();
    this.subscriptions = new Map(); // subscription_id -> entry
    this.byTarget = new Map(); // target_id -> { ids: Set<string>, starting: Promise|null, started: boolean, speaker: boolean, appliedSpeaker: boolean|null, meta: object|null }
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

  /** `speaker` false: the machine itself stays silent while this runs. `onEnded`: called when it ends by itself. */
  async subscribe({ tab_id, target_id, generation, speaker = true, onEnded = null }) {
    if (typeof tab_id !== "string" || !tab_id || typeof target_id !== "string" || !target_id || !Number.isSafeInteger(generation) || generation < 1) {
      throw new BrowserActionError("invalid_request", "invalid browser audio subscription");
    }
    if (this.subscriptions.size >= MAX_AUDIO_SUBSCRIPTIONS) {
      throw new BrowserActionError("browser_audio_limit", "too many browser audio subscriptions");
    }
    if (typeof this.startCapture !== "function") {
      throw new BrowserActionError("browser_audio_unavailable", "browser audio capture unavailable");
    }

    const subscription_id = `host-audio-${randomUUID()}`;
    const wantSpeaker = speaker !== false;
    let group = this.byTarget.get(target_id);
    const createdGroup = !group;
    if (!group) {
      group = {
        ids: new Set(),
        starting: null,
        started: false,
        speaker: wantSpeaker,
        startedSpeaker: wantSpeaker,
        appliedSpeaker: null,
        syncingSpeaker: null,
        meta: null,
      };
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
      onEnded,
      lastActivityAt: this.now(),
    };
    this.subscriptions.set(subscription_id, entry);
    group.ids.add(subscription_id);

    try {
      if (createdGroup) {
        const startedSpeaker = group.startedSpeaker;
        group.starting = Promise.resolve().then(() => this.startCapture(target_id, { speaker: startedSpeaker }));
      }
      const starting = group.starting;
      let meta = group.meta;
      if (starting) {
        try {
          meta = await starting;
          group.started = true;
          if (group.appliedSpeaker === null) group.appliedSpeaker = group.startedSpeaker;
        } finally {
          if (group.starting === starting) group.starting = null;
        }
      }
      // Guard against retirement/unsubscribe while startCapture was awaiting.
      if (!this.subscriptions.has(subscription_id) || entry.ended) {
        throw new UserDomainRefusal("stale_reference", "audio_subscription_closed");
      }
      if (group.started && group.appliedSpeaker !== group.speaker) {
        await this.syncSpeaker(target_id, group).catch(() => {});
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
      const activeGroup = this.byTarget.get(target_id);
      if (group.ids.size === 0) {
        if (activeGroup === group && !group.starting) {
          this.byTarget.delete(target_id);
        }
        if (group.started && (activeGroup === group || !activeGroup)) {
          group.started = false;
          await Promise.resolve(this.stopCapture?.(target_id)).catch(() => {});
        }
      }
      throw error;
    }
  }

  async syncSpeaker(target_id, group) {
    if (group.syncingSpeaker) return group.syncingSpeaker;
    const run = (async () => {
      while (this.byTarget.get(target_id) === group && group.ids.size > 0 && group.started) {
        const desired = group.speaker;
        if (group.appliedSpeaker === desired) break;
        if (this.setCaptureSpeaker) {
          await Promise.resolve(this.setCaptureSpeaker(target_id, desired));
        }
        if (this.byTarget.get(target_id) !== group) break;
        group.appliedSpeaker = desired;
      }
    })().finally(() => {
      if (group.syncingSpeaker === run) group.syncingSpeaker = null;
    });
    group.syncingSpeaker = run;
    return run;
  }

  /** Row 2272: switch host loudspeaker playback on/off for an active capture without interrupting remote Opus frames. */
  async setSpeaker(target_id, speaker) {
    if (typeof target_id !== "string" || !target_id) return false;
    const group = this.byTarget.get(target_id);
    if (!group || group.ids.size === 0) return false;
    group.speaker = speaker !== false;
    if (group.starting) {
      try { await group.starting; } catch { return false; }
      if (this.byTarget.get(target_id) !== group || group.ids.size === 0) return false;
    }
    if (!group.started) return false;
    await this.syncSpeaker(target_id, group);
    return this.byTarget.get(target_id) === group && group.ids.size > 0;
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
      throw new BrowserActionError("invalid_request", "missing audio subscription_id");
    }
    const entry = this.subscriptions.get(subscription_id);
    if (!entry) {
      throw new UserDomainRefusal("stale_reference", "audio_subscription_closed");
    }
    entry.lastActivityAt = this.now();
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
    entry.lastActivityAt = this.now();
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
    if (!entry) return { unsubscribed: false, tab_id: null };
    entry.ended = true;
    entry.reason ??= "unsubscribed";
    entry.frames.length = 0;
    this.subscriptions.delete(subscription_id);
    this.wake(entry);
    const group = this.byTarget.get(entry.target_id);
    if (group) {
      group.ids.delete(subscription_id);
      if (group.ids.size === 0 && !group.starting) {
        this.byTarget.delete(entry.target_id);
        if (group.started) {
          group.started = false;
          await Promise.resolve(this.stopCapture?.(entry.target_id)).catch(() => {});
        }
      }
    }
    return { unsubscribed: true, tab_id: entry.tab_id };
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
      entry.onEnded?.();
    }
    if (!notifyStop || !group.started) return Promise.resolve();
    group.started = false;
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

  async reapIdle(now = this.now()) {
    const staleIds = [];
    for (const [id, entry] of this.subscriptions) {
      if (entry.ended || entry.waiters.size > 0) continue;
      if (now - entry.lastActivityAt >= this.idleTimeoutMs) {
        staleIds.push(id);
      }
    }
    for (const id of staleIds) {
      const entry = this.subscriptions.get(id);
      if (!entry || entry.ended || entry.waiters.size > 0) continue;
      entry.reason ??= "idle_timeout";
      await this.unsubscribe(id);
      entry.onEnded?.();
    }
    return staleIds.length;
  }

  wake(entry) {
    for (const notify of [...entry.waiters]) notify();
  }
}
