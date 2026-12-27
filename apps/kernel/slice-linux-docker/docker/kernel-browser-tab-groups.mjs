// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {NativeTabState,nativeWindowChangedBinding,nativeBoundsPayload} from "./kernel-browser-native-tab-state.mjs";
// MP-08/MP-11 (Miguel 2026-10-14 19:54Z): a built-in component extension of the
// kernel's own Chromium groups each agent's Tabs in the native tab strip under the
// agent's name; the person's Tabs stay ungrouped. The kernel writes it, loads it
// only over its private CDP pipe and drives it there; it never reads page content
// (debugger is used only for getTargets, to map CDP target ids to tab ids, never attach).
import { createHash } from "node:crypto";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

// The id is derived from this public key (no private key exists for it).
const key = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAwYnjYNb6F8Ak7OPn0a85KRhnnRvl5QsdWIl3tFtHPubMMulPEXLM8cmUT8vgE3lmHYkwpPAowsy9nSQJIvGg72eSsOQDqcieYRlY6mrrHOQq8SGfdYN5R/a5iEzOivE4q9GaM/dIQ11NYMs2X45oL172k2rvsZ0QqbC/oEMhWAwFrHidbB3yx/O7txxTz6Ds0/o97sSGHGvdsM1dtLN0nvOJkYbX6PFEADq3wP/eQzfiPsda6rH4whZejgrFDyuOXMv7dfjHFLWseuVG7XCPMB0vBBULhhLrDoTezQAteqBOmsAuRTAhws60ucpF8J1b3vvu/HcZBCwygdTmV/5o3QIDAQAB";
export const TAB_GROUPS_EXTENSION_ID = "ecideajikgeiboaphimcgeahicjgcfea";
export const TAB_GROUPS_LOAD_TIMEOUT_MS = 12_000;
export const TAB_AUDIO_BINDING = "__charioxBrowserAudio";
export const TAB_AUDIO_OFFSCREEN_PATH = "/offscreen.html";
const manifest = { manifest_version: 3, name: "Chariox tab groups", version: "1", key, permissions: ["tabs", "tabGroups", "debugger", "favicon", "tabCapture", "offscreen"], background: { service_worker: "sw.js" } };
const workerTemplate = `// MP-08/MP-11: driven by the kernel over CDP.
const invalidateNativeState = payload => () => globalThis[${JSON.stringify(nativeWindowChangedBinding)}]?.(payload);
// The payload only names the event kind (diagnostics); every kind but bounds retires the guards.
// Only the person changes the shown Tab: the Tab each window shows is tracked so a page opened by a Tab nobody
// is looking at never takes the view. Agent input also keeps popups behind a shown opener.
const shown = new Map(), made = new Map(), agentOpeners = new Map();
// Chrome may report a page's new Tab as created inactive and activate it a moment later: a Tab activated right after its
// creation by an opener that was not the shown Tab is put back behind it, like one created active.
const keepActivated = (info, before) => {
  const tab = made.get(info.tabId);
  // Only the initial activation belongs to opening; subsequent selections belong to the person.
  if (!tab?.initial) return;
  tab.initial = false;
  if (Date.now() - tab.at < 1500 && tab.opener !== undefined && before !== undefined && before !== info.tabId && (tab.agent || tab.opener !== before)) chrome.tabs.update(before, { active: true }).catch(() => {});
};
for (const [kind, event] of [['activated', chrome.tabs.onActivated], ['removed', chrome.tabs.onRemoved], ['windowRemoved', chrome.windows.onRemoved]]) event?.addListener?.(info => { if (kind === 'activated' && info) { const before = shown.get(info.windowId); shown.set(info.windowId, info.tabId); keepActivated(info, before); } if (kind === 'windowRemoved' && typeof info === 'number') watchedWindows.delete(info); invalidateNativeState(kind)(); });
chrome.tabs.onUpdated?.addListener?.((_id, changeInfo) => {
  if (changeInfo?.mutedInfo !== undefined) invalidateNativeState('muted')();
  if (changeInfo?.audible !== undefined) invalidateNativeState('audible')();
});
// Chrome also reports the zoom it applies to a newly committed page; only a changed factor can change the layout.
chrome.tabs.onZoomChange?.addListener?.(info => invalidateNativeState(typeof info?.oldZoomFactor === 'number' && info.oldZoomFactor === info.newZoomFactor ? 'zoomsame' : 'zoom')());
chrome.windows.onBoundsChanged?.addListener?.(invalidateNativeState(${JSON.stringify(nativeBoundsPayload)}));
const targetTabs = async () => new Map((await chrome.debugger.getTargets()).filter(t => t.tabId !== undefined).map(t => [t.id, t.tabId]));
// An extension API call every 20 s keeps this worker alive for the kernel.
setInterval(() => chrome.runtime.getPlatformInfo(), 20000);
chrome.tabs.query?.({ active: true })?.then?.(tabs => { for (const tab of tabs) if (!shown.has(tab.windowId)) shown.set(tab.windowId, tab.id); })?.catch?.(() => {});
const keepShown = (tab, previous, agent) => {
  if (tab.active && tab.openerTabId !== undefined && previous !== undefined && previous !== tab.id && (agent || tab.openerTabId !== previous)) chrome.tabs.update(previous, { active: true }).catch(() => {});
};
// MP-08/MP-10: page popups and second windows stay inside the shared browser.
// Row 871: kernel-assigned watched-view windows (windowId -> watched tabId) stay separate so each watched view paints at full rate.
// The kernel identifies its internal keepalive before popup folding is enabled.
let keepaliveTab = null;
const watchedWindows = new Map();
// Counts the person's selections: a fold decides its foreground before an asynchronous move, and a selection made
// meanwhile is newer than that decision.
let selectionEpoch = 0;
const fold = async (id, tries = 100) => {
  if (id === keepaliveTab) return;
  const tab = await chrome.tabs.get(id);
  if (watchedWindows.get(tab.windowId) === id) return;
  const windows = await chrome.windows.getAll({ windowTypes: ["normal", "popup"] });
  const main = windows.filter(window => window.type === "normal").sort((a, b) => a.id - b.id)[0];
  const current = windows.find(window => window.id === tab.windowId);
  if (!current || (current.type === "popup" && keepaliveTab === null)) return;
  // The opener may have closed its last Tab before its popup arrived. Promote
  // that existing page instead of leaving a popup without a tabbed window.
  if (!main) { await chrome.windows.create({ tabId: id, type: "normal", focused: true }); return; }
  if (tab.windowId === main.id) return;
  const previous = shown.get(main.id), watched = !made.get(id)?.agent && tab.openerTabId !== undefined && tab.openerTabId === previous, epoch = selectionEpoch;
  try { await chrome.tabs.move(id, { windowId: main.id, index: -1 }); }
  catch (error) {
    if (!tries || !/dragging/.test(error?.message)) throw error;
    await new Promise(resolve => setTimeout(resolve, 100));
    return fold(id, tries - 1);
  }
  if (epoch !== selectionEpoch) return;
  if (watched) {
    await chrome.tabs.update(id, { active: true });
    if (epoch === selectionEpoch) await chrome.windows.update(main.id, { focused: true });
  } else if (previous !== undefined) {
    // A Tab moved in behind the shown one keeps the size of the window it came from and is not laid out in this one:
    // it paints nothing, so no view or screenshot of it can start. Select it once and put the shown Tab back in the
    // same step (as for a Tab Chrome activates on opening), which lays it out at this window's size.
    // A person's selection made during either wait is newer than this fold and keeps the view.
    const moved = await chrome.tabs.get(id);
    if (epoch !== selectionEpoch) return;
    if (!moved.active) await chrome.tabs.update(id, { active: true }).catch(() => {});
    if (epoch !== selectionEpoch) return;
    await chrome.tabs.update(previous, { active: true }).catch(() => {});
  }
};
chrome.tabs.onCreated.addListener(tab => { const agent = Date.now() <= (agentOpeners.get(tab.openerTabId) ?? 0); made.set(tab.id, { opener: tab.openerTabId, agent, initial: true, at: Date.now() }); if (made.size > 64) made.delete(made.keys().next().value); keepShown(tab, shown.get(tab.windowId), agent); fold(tab.id).catch(() => {}); });
chrome.tabs.onAttached.addListener(id => fold(id).catch(() => {}));
// MP-08/MP-10/MP-11: one fresh native query supplies active identity and
// dimensions. Parallel read-only inventory never caches admission authority;
// a newly created Tab absent from this inventory is refused until the next read.
const activeViewport = async (windowId) => {
  const [windows, ids] = await Promise.all([chrome.windows.getAll({ windowTypes: ["normal"] }), targetTabs()]);
  const normals = windows.filter(w => !w.type || w.type === "normal").sort((a, b) => a.id - b.id);
  const normal = windowId !== undefined ? normals.find(w => w.id === windowId) : normals[0];
  if (!normal) return null;
  const [tab] = await chrome.tabs.query({ active: true, windowId: normal.id });
  for (const [target, id] of ids) if (id === tab?.id) return {target_id: target, width: tab.width, height: tab.height};
  return null;
};
const icons = new Map();
const favicon = async target => {
  try {
    const id = (await targetTabs()).get(target);
    if (id === undefined) return null;
    const tab = await chrome.tabs.get(id);
    if (!/^https?:/.test(tab.url ?? '')) return null;
    const key = JSON.stringify([tab.url, tab.favIconUrl]);
    if (icons.get(id)?.key === key && performance.now() - icons.get(id).checked < 5000) return icons.get(id).value;
    // Chrome supplies a raster from its own cache; no client fetch of a site URL.
    const url = new URL(chrome.runtime.getURL('/_favicon/'));
    url.searchParams.set('pageUrl', tab.url); url.searchParams.set('size', '32');
    const response = await fetch(url, {signal: AbortSignal.timeout(2000)});
    if (!response.ok) return null;
    const reader = response.body.getReader(), chunks = []; let size = 0;
    for (;;) { const part = await reader.read(); if (part.done) break; size += part.value.length; if (size > 16384) { await reader.cancel(); return null; } chunks.push(part.value); }
    const bytes = new Uint8Array(size); let at = 0; for (const chunk of chunks) { bytes.set(chunk, at); at += chunk.length; }
    if (size < 33 || ![137,80,78,71,13,10,26,10].every((v,i) => bytes[i] === v)) return null;
    const view = new DataView(bytes.buffer), width = view.getUint32(16), height = view.getUint32(20);
    if (!width || !height || width > 32 || height > 32) return null;
    const value = btoa(String.fromCharCode(...bytes));
    icons.set(id, {key, value, checked: performance.now()}); while (icons.size > 32) icons.delete(icons.keys().next().value);
    return value;
  } catch {
    // Favicon failures do not retire native input: this is optional presentation.
    return null;
  }
};
// Row 1347: per-tab Opus capture via MV3 offscreen document (tab-only audio, never host mic).
let audioPort = null;
let closingAudioOffscreen = null;
let creatingAudioOffscreen = null;
const audioPortWaiters = [];
const audioCaptures = new Set();
const closeAudioOffscreenIfIdle = () => {
  if (audioCaptures.size > 0) return Promise.resolve();
  if (closingAudioOffscreen) return closingAudioOffscreen;
  const dyingPort = audioPort;
  audioPort = null;
  try { dyingPort?.disconnect?.(); } catch {}
  closingAudioOffscreen = Promise.resolve(chrome.offscreen?.closeDocument?.())
    .catch(() => {})
    .finally(() => { closingAudioOffscreen = null; });
  return closingAudioOffscreen;
};
chrome.runtime?.onConnect?.addListener?.(port => {
  if (port?.name !== "chariox-audio") return;
  audioPort = port;
  port.onMessage.addListener(msg => {
    if (msg?.op === "ended" && typeof msg.target === "string") {
      audioCaptures.delete(msg.target);
      void closeAudioOffscreenIfIdle();
    }
    try { globalThis[${JSON.stringify(TAB_AUDIO_BINDING)}]?.(JSON.stringify(msg)); } catch {}
  });
  port.onDisconnect.addListener(() => {
    if (audioPort !== port) return;
    audioPort = null;
    for (const target of [...audioCaptures]) {
      audioCaptures.delete(target);
      try { globalThis[${JSON.stringify(TAB_AUDIO_BINDING)}]?.(JSON.stringify({ op: "ended", target, reason: "offscreen_disconnected" })); } catch {}
    }
  });
  while (audioPortWaiters.length) audioPortWaiters.shift()(port);
});
const ensureAudioOffscreen = () => {
  if (audioPort) return Promise.resolve(audioPort);
  if (creatingAudioOffscreen) return creatingAudioOffscreen;
  const run = (async () => {
    if (closingAudioOffscreen) await closingAudioOffscreen;
    if (audioPort) return audioPort;
    const has = await chrome.offscreen?.hasDocument?.()?.catch?.(() => false);
    if (has && !audioPort) {
      await Promise.resolve(chrome.offscreen?.closeDocument?.()).catch(() => {});
    }
    if (!audioPort) {
      await chrome.offscreen.createDocument({
        url: "offscreen.html",
        reasons: ["USER_MEDIA"],
        justification: "Stream owned browser tab audio to an authenticated remote viewer",
      });
    }
    if (audioPort) return audioPort;
    return await new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        const idx = audioPortWaiters.indexOf(onPort);
        if (idx >= 0) audioPortWaiters.splice(idx, 1);
        reject(new Error("audio_offscreen_timeout"));
      }, 5000);
      const onPort = port => { clearTimeout(timer); resolve(port); };
      audioPortWaiters.push(onPort);
    });
  })().finally(() => {
    if (creatingAudioOffscreen === run) creatingAudioOffscreen = null;
  });
  creatingAudioOffscreen = run;
  return run;
};
globalThis.charioxTabs = {
  revision: __CHARIOX_TABS_REVISION__,
  favicon,
  async startAudioCapture(target, speaker = true) {
    const id = (await targetTabs()).get(target);
    if (id === undefined) throw new Error("tab_unavailable");
    const streamId = await new Promise((resolve, reject) => {
      chrome.tabCapture.getMediaStreamId({ targetTabId: id }, sid => {
        if (chrome.runtime.lastError) reject(new Error(chrome.runtime.lastError.message));
        else if (!sid) reject(new Error("tab_capture_unavailable"));
        else resolve(sid);
      });
    });
    audioCaptures.add(target);
    try {
      const port = await ensureAudioOffscreen();
      port.postMessage({ op: "start", target, streamId, sampleRate: 48000, channels: 2, bitrate: 64000, speaker });
    } catch (error) {
      audioCaptures.delete(target);
      void closeAudioOffscreenIfIdle();
      throw error;
    }
    return { codec: "opus", sample_rate_hz: 48000, channels: 2, frame_duration_us: 20000 };
  },
  async setAudioSpeaker(target, speaker) {
    if (!audioCaptures.has(target)) return false;
    try { audioPort?.postMessage({ op: "speaker", target, speaker: speaker !== false }); } catch {}
    return true;
  },
  async stopAudioCapture(target) {
    audioCaptures.delete(target);
    try { audioPort?.postMessage({ op: "stop", target }); } catch {}
    await closeAudioOffscreenIfIdle();
    return true;
  },
  async stopAllAudioCaptures() {
    for (const target of [...audioCaptures]) {
      audioCaptures.delete(target);
      try { audioPort?.postMessage({ op: "stop", target }); } catch {}
    }
    await closeAudioOffscreenIfIdle();
    return true;
  },
  async setMuted(target, muted) {
    const id = (await targetTabs()).get(target);
    if (id === undefined) return null;
    const updated = await chrome.tabs.update(id, { muted: Boolean(muted) });
    return Boolean(updated?.mutedInfo?.muted);
  },
  async audioStates() {
    const ids = await targetTabs(), muted = [], audible = [];
    for (const [target, id] of ids) {
      try {
        const tab = await chrome.tabs.get(id);
        const isMuted = Boolean(tab?.mutedInfo?.muted);
        if (isMuted) muted.push(target);
        if (tab?.audible && !isMuted) audible.push(target);
      } catch {}
    }
    return { muted, audible };
  },
  async mutedTargets() {
    return (await globalThis.charioxTabs.audioStates()).muted;
  },
  async audibleTargets() {
    return (await globalThis.charioxTabs.audioStates()).audible;
  },
  // Physical Chrome input and show_tab announce the person's choice before dispatch.
  personSelection() { selectionEpoch++; for (const tab of made.values()) { tab.initial = false; tab.agent = false; } agentOpeners.clear(); },
  // Capture the actor before dispatch; Chrome retains transient opening activation for five seconds.
  // The next person's page or Chrome input retires it, even when they are watching an agent's Tab.
  async openingInput(target, agent) {
    const id = (await targetTabs()).get(target);
    if (id === undefined) throw new Error('popup opener is unavailable');
    if (agent) agentOpeners.set(id, Date.now() + 5000); else agentOpeners.delete(id);
    while (agentOpeners.size > 64) agentOpeners.delete(agentOpeners.keys().next().value);
  },
  async keepalive(target) { keepaliveTab = (await targetTabs()).get(target) ?? null; },
  async viewport(target) {
    if (target === undefined) return activeViewport();
    const id = (await targetTabs()).get(target);
    if (id === undefined) return null;
    const tab = await chrome.tabs.get(id);
    return {target_id: target, width: tab.width, height: tab.height};
  },
  async tabWindow(target) {
    const id = (await targetTabs()).get(target);
    if (id === undefined) return null;
    const tab = await chrome.tabs.get(id);
    return {target_id: target, width: tab.width, height: tab.height, window_id: tab.windowId, active: tab.active === true};
  },
  async assignWatchedWindow(target, slotIndex, width, height, maxWidth, maxHeight) {
    const id = (await targetTabs()).get(target);
    if (id === undefined) return null;
    const [tab, windows] = await Promise.all([chrome.tabs.get(id), chrome.windows.getAll({ windowTypes: ["normal"] })]);
    const normals = windows.filter(w => !w.type || w.type === "normal").sort((a, b) => a.id - b.id);
    const main = normals[0];
    if (!main) return null;
    if (slotIndex === 0) {
      if (tab.windowId !== main.id && watchedWindows.get(tab.windowId) === id) {
        watchedWindows.delete(tab.windowId);
        await chrome.tabs.move(id, { windowId: main.id, index: -1 });
      }
      if (!tab.active || tab.windowId !== main.id) await chrome.tabs.update(id, { active: true });
      return { window_id: main.id, created: false, main: true };
    }
    if (tab.windowId !== main.id && watchedWindows.get(tab.windowId) === id) {
      if (!tab.active) await chrome.tabs.update(id, { active: true });
      return { window_id: tab.windowId, created: false, main: false };
    }
    const mainTabs = await chrome.tabs.query({ windowId: main.id });
    if (tab.windowId === main.id && mainTabs.length <= 1) {
      if (!tab.active) await chrome.tabs.update(id, { active: true });
      return { window_id: main.id, created: false, main: true };
    }
    const step = 16;
    const w = Number.isSafeInteger(width) && width >= 320 ? width : (main.width || 1280);
    const h = Number.isSafeInteger(height) && height >= 200 ? height : (main.height || 887);
    const left = Math.min(slotIndex * step, Math.max(0, (maxWidth || 2560) - w));
    const top = Math.min(slotIndex * step, Math.max(0, (maxHeight || 2647) - h));
    const created = await chrome.windows.create({ tabId: id, type: "normal", left, top, width: w, height: h, focused: false });
    watchedWindows.set(created.id, id);
    return { window_id: created.id, created: true, main: false };
  },
  async releaseWatchedWindow(target) {
    const id = (await targetTabs()).get(target);
    if (id === undefined) return { released: false };
    const [tab, windows] = await Promise.all([chrome.tabs.get(id), chrome.windows.getAll({ windowTypes: ["normal"] })]);
    const normals = windows.filter(w => !w.type || w.type === "normal").sort((a, b) => a.id - b.id);
    const main = normals[0];
    if (!main || tab.windowId === main.id || watchedWindows.get(tab.windowId) !== id) return { released: false };
    const oldWin = tab.windowId;
    watchedWindows.delete(oldWin);
    const previous = shown.get(main.id);
    await chrome.tabs.move(id, { windowId: main.id, index: -1 });
    if (previous !== undefined && previous !== id) await chrome.tabs.update(previous, { active: true }).catch(() => {});
    return { released: true, window_id: main.id, closed_window_id: oldWin };
  },
  async active(windowId) { return (await activeViewport(windowId))?.target_id ?? null; },
  async sync(groups) {
    const ids = await targetTabs(), grouped = new Set();
    for (const { target_ids, title, color } of groups) {
      const tabIds = target_ids.map(id => ids.get(id)).filter(id => id !== undefined);
      if (!tabIds.length) continue;
      const members = (await Promise.all(tabIds.map(id => chrome.tabs.get(id)))).filter(tab => !watchedWindows.has(tab.windowId));
      if (!members.length) continue;
      const groupTabIds = members.map(tab => tab.id), windowId = members[0].windowId;
      // The title carries the agent's live mark, so the group is found by the Tabs it already holds.
      const held = members.find(tab => Number.isInteger(tab.groupId) && tab.groupId !== -1 && tab.windowId === windowId);
      // A title change (the spinner) must not regroup Tabs or touch how the person laid the strip out: a collapsed group stays collapsed.
      const complete = held && members.every(tab => tab.groupId === held.groupId);
      const groupId = complete ? held.groupId : await chrome.tabs.group({ tabIds: groupTabIds, ...(held ? { groupId: held.groupId } : { createProperties: { windowId } }) });
      await chrome.tabGroups.update(groupId, { title, color });
      groupTabIds.forEach(id => grouped.add(id));
    }
    const loose = (await chrome.tabs.query({})).filter(tab => tab.groupId !== -1 && !grouped.has(tab.id) && !watchedWindows.has(tab.windowId)).map(tab => tab.id);
    if (loose.length) await chrome.tabs.ungroup(loose);
    return true;
  },
};
`;

const offscreenHtml = '<!doctype html><meta charset="utf-8"><script src="offscreen.js"></script>\n';
const offscreenScript = `// Row 1347: captures owned tab audio via tabCapture and encodes 20 ms Opus frames.
const port = chrome.runtime.connect({ name: "chariox-audio" });
const active = new Map();
const SILENCE_EPSILON = 1e-5;
const TRAILING_SILENT_FRAMES = 4;

function bytesToBase64(bytes) {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  }
  return btoa(binary);
}

function frameHasSignal(audioData) {
  try {
    const frames = audioData.numberOfFrames;
    if (!frames) return false;
    const channelCount = Math.max(1, audioData.numberOfChannels || 1);
    const sample = new Float32Array(frames);
    for (let planeIndex = 0; planeIndex < channelCount; planeIndex++) {
      audioData.copyTo(sample, { planeIndex, format: "f32-planar" });
      for (let i = 0; i < sample.length; i++) {
        if (Math.abs(sample[i]) > SILENCE_EPSILON) return true;
      }
    }
    return false;
  } catch {
    return true;
  }
}

function stopTarget(target) {
  const entry = active.get(target);
  if (!entry) return;
  active.delete(target);
  entry.stop();
}

port.onMessage.addListener(async msg => {
  if (!msg || typeof msg !== "object") return;
  if (msg.op === "stop") {
    stopTarget(msg.target);
    return;
  }
  if (msg.op === "speaker") {
    if (typeof msg.target === "string") {
      active.get(msg.target)?.setSpeaker?.(msg.speaker !== false);
    }
    return;
  }
  if (msg.op !== "start" || typeof msg.target !== "string" || typeof msg.streamId !== "string") return;
  stopTarget(msg.target);
  const target = msg.target;
  const sampleRate = Number.isInteger(msg.sampleRate) ? msg.sampleRate : 48000;
  const channels = Number.isInteger(msg.channels) ? msg.channels : 2;
  const bitrate = Number.isInteger(msg.bitrate) ? msg.bitrate : 64000;
  let stream = null;
  let encoder = null;
  let reader = null;
  let localPlaybackCtx = null;
  let localPlaybackSource = null;
  let desiredSpeaker = msg.speaker !== false;
  let stopped = false;
  const closeLocalPlayback = () => {
    try { localPlaybackSource?.disconnect?.(); } catch {}
    try { localPlaybackCtx?.close?.()?.catch?.(() => {}); } catch {}
    localPlaybackSource = null;
    localPlaybackCtx = null;
  };
  const applyLocalPlayback = enabled => {
    desiredSpeaker = enabled !== false;
    if (stopped || !stream) return;
    if (!desiredSpeaker) {
      closeLocalPlayback();
      return;
    }
    if (localPlaybackCtx || typeof AudioContext === "undefined") return;
    try {
      localPlaybackCtx = new AudioContext();
      localPlaybackSource = localPlaybackCtx.createMediaStreamSource(stream);
      localPlaybackSource.connect(localPlaybackCtx.destination);
      localPlaybackCtx.resume?.()?.catch?.(() => {});
    } catch {
      closeLocalPlayback();
    }
  };
  const finish = (notifyReason) => {
    if (stopped) return;
    stopped = true;
    active.delete(target);
    try { reader?.cancel?.()?.catch?.(() => {}); } catch {}
    try { if (encoder && encoder.state !== "closed") encoder.close(); } catch {}
    closeLocalPlayback();
    try { stream?.getTracks?.().forEach(track => track.stop()); } catch {}
    if (notifyReason) {
      try { port.postMessage({ op: "ended", target, reason: notifyReason }); } catch {}
    }
  };
  active.set(target, { stop: () => finish(null), setSpeaker: applyLocalPlayback });
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      audio: { mandatory: { chromeMediaSource: "tab", chromeMediaSourceId: msg.streamId } },
      video: false,
    });
    if (stopped) {
      stream.getTracks().forEach(track => track.stop());
      return;
    }
    const track = stream.getAudioTracks()[0];
    if (!track || typeof AudioEncoder === "undefined" || typeof MediaStreamTrackProcessor === "undefined") {
      finish("audio_encoder_unavailable");
      return;
    }
    track.addEventListener("ended", () => finish("track_ended"), { once: true });
    let seq = 0;
    let configuredSampleRate = 0;
    let configuredChannels = 0;
    let outputSampleRate = sampleRate;
    let outputChannels = channels;
    encoder = new AudioEncoder({
      output: (chunk, metadata) => {
        if (stopped || !chunk.byteLength) return;
        const decodedRate = metadata?.decoderConfig?.sampleRate;
        const decodedChannels = metadata?.decoderConfig?.numberOfChannels;
        if (Number.isInteger(decodedRate) && decodedRate > 0) outputSampleRate = decodedRate;
        if (Number.isInteger(decodedChannels) && decodedChannels >= 1 && decodedChannels <= 2) {
          outputChannels = decodedChannels;
        }
        const bytes = new Uint8Array(chunk.byteLength);
        chunk.copyTo(bytes);
        try {
          port.postMessage({
            op: "frame",
            target,
            seq: ++seq,
            timestamp_us: Math.max(0, Math.round(chunk.timestamp || 0)),
            duration_us: Math.max(1, Math.round(chunk.duration || 20000)),
            codec: "opus",
            sample_rate_hz: outputSampleRate,
            channels: outputChannels,
            data_base64: bytesToBase64(bytes),
          });
        } catch {
          finish(null);
        }
      },
      error: () => finish("encoder_error"),
    });
    // Configure lazily from the captured AudioData's actual sample rate and channel count so
    // confined Linux (44100 Hz) and non-48 kHz/mono host mixers do not trigger EncodingError.
    const ensureConfigured = async (inputRate, inputChannels) => {
      const nextRate = Number.isInteger(inputRate) && inputRate > 0 ? inputRate : sampleRate;
      const nextChannels = Number.isInteger(inputChannels) && inputChannels >= 1 && inputChannels <= 2
        ? inputChannels
        : null;
      if (!nextChannels) {
        finish("opus_unsupported");
        return false;
      }
      if (configuredSampleRate === nextRate && configuredChannels === nextChannels && encoder.state === "configured") {
        return true;
      }
      if (configuredSampleRate > 0 && encoder.state === "configured") {
        await encoder.flush().catch(() => {});
        if (stopped || encoder.state === "closed") return false;
      }
      const config = { codec: "opus", sampleRate: nextRate, numberOfChannels: nextChannels, bitrate };
      const support = await AudioEncoder.isConfigSupported(config).catch(() => null);
      if (stopped || encoder.state === "closed") return false;
      if (!support?.supported) {
        finish("opus_unsupported");
        return false;
      }
      configuredSampleRate = nextRate;
      configuredChannels = nextChannels;
      outputSampleRate = sampleRate;
      outputChannels = nextChannels;
      encoder.configure(config);
      return true;
    };
    // tabCapture mutes the tab's default host output; route it back to AudioContext.destination
    // only while a same-computer viewer watches this tab (Row 2272). Row 1764: an App's sound
    // that a screen elsewhere hears stays off this machine's speaker.
    applyLocalPlayback(desiredSpeaker);
    reader = new MediaStreamTrackProcessor({ track }).readable.getReader();
    let silentCount = TRAILING_SILENT_FRAMES;
    while (!stopped) {
      const { value, done } = await reader.read();
      if (done || !value || stopped) {
        value?.close?.();
        break;
      }
      try {
        if (!(await ensureConfigured(value.sampleRate, value.numberOfChannels))) break;
        const audible = frameHasSignal(value);
        if (audible) {
          silentCount = 0;
          if (encoder.state === "configured") encoder.encode(value);
        } else if (silentCount < TRAILING_SILENT_FRAMES) {
          silentCount += 1;
          if (encoder.state === "configured") encoder.encode(value);
        }
      } finally {
        value.close();
      }
    }
    finish("stream_closed");
  } catch (error) {
    finish(error?.name || "capture_failed");
  }
});
`;

// Content-addressed revision: any change to manifest, sw.js, or offscreen audio files automatically
// invalidates a stale extension cached inside an existing Chromium profile without manual bumps.
export const TAB_GROUPS_WORKER_REVISION = createHash("sha256")
  .update(JSON.stringify(manifest))
  .update("\0")
  .update(workerTemplate)
  .update("\0")
  .update(offscreenHtml)
  .update("\0")
  .update(offscreenScript)
  .digest("hex")
  .slice(0, 16);
export const TAB_GROUPS_REVISION_CHECK = `charioxTabs.revision === ${JSON.stringify(TAB_GROUPS_WORKER_REVISION)}`;
const worker = workerTemplate.replace("__CHARIOX_TABS_REVISION__", JSON.stringify(TAB_GROUPS_WORKER_REVISION));

export async function writeTabGroupsExtension(root) {
  const directory = path.join(root, "tab-groups-extension");
  await mkdir(directory, { recursive: true, mode: 0o755 });
  await writeFile(path.join(directory, "manifest.json"), JSON.stringify(manifest), { mode: 0o644 });
  await writeFile(path.join(directory, "sw.js"), worker, { mode: 0o644 });
  await writeFile(path.join(directory, "offscreen.html"), offscreenHtml, { mode: 0o644 });
  await writeFile(path.join(directory, "offscreen.js"), offscreenScript, { mode: 0o644 });
  return directory;
}

const colors = ["blue", "red", "yellow", "green", "pink", "purple", "cyan", "orange"];
const colorOf = label => colors[[...label].reduce((sum, c) => (sum * 31 + c.codePointAt(0)) >>> 0, 7) % colors.length];

export class ChromeTabGroups {
  constructor(connection, onChange, onAudioEvent = null) {
    this.connection = connection; this.session = null; this.everAttached = false; this.signature = "[]"; this.syncEpoch = 0; this.agentOpeners = new Map();
    this.closeAbort = new AbortController();
    this.onAudioEvent = onAudioEvent;
    this.audioOff = typeof onAudioEvent === "function" && typeof connection.subscribe === "function"
      ? connection.subscribe(message => {
        if (!this.session || message?.sessionId !== this.session) return;
        if (message.method === "Runtime.bindingCalled" && message.params?.name === TAB_AUDIO_BINDING && typeof message.params.payload === "string") {
          try { this.onAudioEvent?.(JSON.parse(message.params.payload)); } catch {}
        }
      })
      : null;
    this.nativeState=new NativeTabState(connection,()=>{this.session=null;},onChange);
  }
  async load(directory, { timeoutMs = TAB_GROUPS_LOAD_TIMEOUT_MS } = {}) {
    // Row 2016: cold Chromium on a slow disk can take >5s to unpack and register the
    // component extension; pass a startup-sized CDP timeout instead of the 5s pipe default.
    const { id } = await this.connection.send("Extensions.loadUnpacked", { path: directory }, undefined, { timeoutMs });
    if (id !== TAB_GROUPS_EXTENSION_ID) throw new Error("MP-11: unexpected kernel tab-groups extension id");
    this.directory = directory;
  }

  async worker(polls) {
    for (let n = 0; n < polls; n++) {
      if (this.nativeState.closed) return null;
      const worker = (await this.connection.send("Target.getTargets")).targetInfos
        .find(target => target.type === "service_worker" && target.url.startsWith(`chrome-extension://${TAB_GROUPS_EXTENSION_ID}/`));
      if (this.nativeState.closed) return null;
      if (worker) return worker;
      await delay(50, undefined, { signal: this.closeAbort.signal }).catch(() => {});
    }
    return null;
  }
  async ensureSession() {
    if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
    if(this.session)return this.session;
    return this.connecting??=(async()=>{
      // Removal/disablement never revives a cached native owner snapshot.
      // Row 2016: on a cold slow-disk launch wait longer before concluding the worker is missing
      // so we do not needlessly uninstall and reload an extension whose service worker is still starting.
      let worker=await this.worker(this.directory&&!this.everAttached?30:10);
      if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
      if(!worker&&this.directory){
        await this.connection.send("Extensions.uninstall",{id:TAB_GROUPS_EXTENSION_ID}).catch(()=>{});
        if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
        await this.load(this.directory);this.signature="[]";worker=await this.worker(60);
      }
      if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
      if(!worker)throw Error("MP-11: kernel tab-groups extension unavailable");
      // MP-08/MP-10: an existing profile can run cached component code even
      // after its files change. Bind first, reload only an older worker, and
      // attach the replacement before exposing native state to callers.
      for(let attempt=0;attempt<2;attempt++){
        const {sessionId}=await this.connection.send("Target.attachToTarget",{targetId:worker.targetId,flatten:true});
        if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
        await this.nativeState.attach(sessionId);
        if (this.onAudioEvent && typeof this.connection.subscribe === "function") {
          await this.connection.send("Runtime.addBinding", { name: TAB_AUDIO_BINDING }, sessionId);
        }
        const {result}=await this.connection.send("Runtime.evaluate",{expression:TAB_GROUPS_REVISION_CHECK,returnByValue:true},sessionId);
        if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
        if(result?.value===true){
          if(this.keepaliveTarget)await this.connection.send("Runtime.evaluate",{expression:`charioxTabs.keepalive(${JSON.stringify(this.keepaliveTarget)})`,awaitPromise:true},sessionId);
          if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
          this.session=sessionId;this.everAttached=true;return sessionId;
        }
        this.nativeState.detach();this.signature="[]";
        if(attempt)throw Error("MP-11: kernel tab-groups extension unavailable");
        if(this.directory){
          await this.connection.send("Extensions.uninstall",{id:TAB_GROUPS_EXTENSION_ID}).catch(()=>{});
          if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
          await this.load(this.directory);
        }else{
          await this.connection.send("Runtime.evaluate",{expression:"chrome.runtime.reload()"},sessionId).catch(()=>{});
          await delay(500, undefined, { signal: this.closeAbort.signal }).catch(() => {});
        }
        if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
        worker=await this.worker(40);
        if(this.nativeState.closed)throw Error('MP-11: native state observer closed');
        if(!worker)throw Error("MP-11: kernel tab-groups extension unavailable");
      }
    })().finally(()=>{this.connecting=null;});
  }
  async evaluate(expression,kind) {
    for(let attempt=0;attempt<2;attempt++){
      try{
        const session=await this.ensureSession(),epoch=this.nativeState.epoch;
        const {result,exceptionDetails}=await this.connection.send("Runtime.evaluate",{expression,awaitPromise:true,returnByValue:true},session);
        if(exceptionDetails)throw Error("MP-11: kernel tab-groups extension failed");
        this.nativeState.remember(kind,result?.value,epoch);return result?.value;
      }catch(error){this.nativeState.detach();if(attempt||this.nativeState.closed)throw error;}
    }
  }
  /** CDP target id of the active Tab in the tabbed window (or specific `windowId`), or null. */
  active(windowId){return windowId===undefined?this.evaluate("charioxTabs.active()",'active'):this.evaluate(`charioxTabs.active(${JSON.stringify(windowId)})`);}
  tabWindow(target){return this.evaluate(`charioxTabs.tabWindow(${JSON.stringify(target)})`);}
  assignWatchedWindow(target,slotIndex,width,height,maxWidth,maxHeight){return this.evaluate(`charioxTabs.assignWatchedWindow(${JSON.stringify(target)},${JSON.stringify(slotIndex)},${JSON.stringify(width)},${JSON.stringify(height)},${JSON.stringify(maxWidth)},${JSON.stringify(maxHeight)})`);}
  releaseWatchedWindow(target){return this.evaluate(`charioxTabs.releaseWatchedWindow(${JSON.stringify(target)})`);}
  personSelection(){this.agentOpeners.clear();return this.evaluate("charioxTabs.personSelection()");}
  openingInput(target,agent){
    const now=Date.now();
    if(agent){
      this.agentOpeners.set(target,now+6000);
      if(this.agentOpeners.size>64)this.agentOpeners.delete(this.agentOpeners.keys().next().value);
      return this.evaluate(`charioxTabs.openingInput(${JSON.stringify(target)},true)`);
    }
    const expiry=this.agentOpeners.get(target);
    if(!expiry||now>expiry){this.agentOpeners.delete(target);return Promise.resolve();}
    this.agentOpeners.delete(target);
    return this.evaluate(`charioxTabs.openingInput(${JSON.stringify(target)},false)`);
  }
  favicon(target){return this.evaluate(`charioxTabs.favicon(${JSON.stringify(target)})`);}
  setMuted(target,muted){return this.evaluate(`charioxTabs.setMuted(${JSON.stringify(target)},${JSON.stringify(Boolean(muted))})`);}
  audioStates(){return this.evaluate("charioxTabs.audioStates()");}
  mutedTargets(){return this.evaluate("charioxTabs.mutedTargets()");}
  audibleTargets(){return this.evaluate("charioxTabs.audibleTargets()");}
  startAudioCapture(target,speaker=true){return this.evaluate(`charioxTabs.startAudioCapture(${JSON.stringify(target)},${speaker!==false})`);}
  setAudioSpeaker(target,speaker){return this.evaluate(`charioxTabs.setAudioSpeaker(${JSON.stringify(target)},${speaker!==false})`);}
  stopAudioCapture(target){return this.evaluate(`charioxTabs.stopAudioCapture(${JSON.stringify(target)})`);}
  stopAllAudioCaptures(){return this.evaluate("charioxTabs.stopAllAudioCaptures()");}
  keepalive(target){this.keepaliveTarget=target;return this.evaluate(`charioxTabs.keepalive(${JSON.stringify(target)})`);}
  /** A target-specific read is geometry only, never active-Tab authority. */
  viewport(target){return this.evaluate(`charioxTabs.viewport(${JSON.stringify(target)})`,target===undefined?'viewport':undefined);}
  nativeStateSupported(){return this.nativeState.supported;}
  nativeStateGuard(){return this.nativeState.guard();}
  cachedActive(){return this.nativeState.cachedActive();}
  cachedViewport(){return this.nativeState.cachedViewport();}
  close(){this.session=null;this.closeAbort.abort();this.agentOpeners.clear();this.audioOff?.();this.audioOff=null;this.nativeState.close();}
  /** groups: [{target_ids, label, mark?}] — one native group per agent label. */
  async sync(groups) {
    // The title carries the agent's live mark ("● Mara", a spinner while it acts); the colour stays the agent's own.
    const spec = groups.map(({ target_ids, label, mark }) => ({ target_ids: [...target_ids].sort(), title: mark ? `${mark} ${label}` : label, color: colorOf(label) }))
      .sort((a, b) => a.title.localeCompare(b.title));
    const signature = JSON.stringify(spec);
    if (signature === this.signature) return false;
    const epoch = (this.syncEpoch += 1);
    await this.evaluate(`charioxTabs.sync(${signature})`);
    if (!this.nativeState.closed) this.signature = epoch === this.syncEpoch ? signature : null;
    return true;
  }
}
