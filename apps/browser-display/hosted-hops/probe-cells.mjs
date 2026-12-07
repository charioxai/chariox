// Paired 10-cell Chariox vs Selkies benchmark helpers:
// - Cell definitions, nearest-rank percentiles, paired spread & gap table
// - Local TLS/WSS terminator for identical opaque-TLS network shaping on both arms
// - Deterministic animated canvas + input fixture for C2b and C10b
import http from 'node:http';
import https from 'node:https';
import net from 'node:net';
import tls from 'node:tls';
import { execFileSync } from 'node:child_process';
import { randomBytes, randomUUID } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { mkdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

export const CELL_SPECS = [
  { id: 'C1_click', name: 'Click to paint', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C2a_key_static', name: 'Keystroke to paint (static)', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C2b_key_animated', name: 'Keystroke to paint (animated)', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C3a_url_suggest', name: 'URL bar type / suggestion paint', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C3b_url_enter', name: 'URL bar Enter to settled page', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C4_link_click', name: 'Link click to settled page', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C5a_tab_switch', name: 'Tab switch to settled page', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C5b_tab_new', name: 'New tab to settled paint', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C5c_tab_close', name: 'Close tab to settled page', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C6a_back', name: 'Back navigation to settled page', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C6b_forward', name: 'Forward navigation to settled page', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C7a_scroll_first', name: 'Scroll first-frame latency', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C7b_scroll_120_20_fps', name: 'Scroll 120px@20Hz FPS', metric: 'fps', lowerIsBetter: false },
  { id: 'C7c_scroll_120_60_fps', name: 'Scroll 120px@60Hz FPS', metric: 'fps', lowerIsBetter: false },
  { id: 'C7d_scroll_16_60_fps', name: 'Scroll 16px@60Hz FPS', metric: 'fps', lowerIsBetter: false },
  { id: 'C7e_scroll_fling_fps', name: 'Scroll inertial fling FPS', metric: 'fps', lowerIsBetter: false },
  { id: 'C8_text_select', name: 'Text selection & drag paint', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C9_resize', name: 'Viewport resize to settled page', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C10a_hover', name: 'Hover visual feedback paint', metric: 'latency_ms', lowerIsBetter: true },
  { id: 'C10b_anim_fps', name: 'Animated canvas 60fps playback', metric: 'fps', lowerIsBetter: false },
];

export function resolveTrialPlan(cfg = {}) {
  const nav = Number(cfg.navTrials ?? 4);
  const tab = Number(cfg.tabTrials ?? 4);
  return {
    C1_click: Number(cfg.clickTrials ?? 10),
    C2a_key_static: Number(cfg.typingTrials ?? 20),
    C2b_key_animated: Number(cfg.animTypingTrials ?? 10),
    C3a_url_suggest: Number(cfg.urlSuggestTrials ?? 6),
    C3b_url_enter: nav,
    C4_link_click: Number(cfg.linkTrials ?? 3),
    C5a_tab_switch: tab,
    C5b_tab_new: Number(cfg.tabLifecycleTrials ?? 3),
    C5c_tab_close: Number(cfg.tabLifecycleTrials ?? 3),
    C6a_back: Number(cfg.historyTrials ?? 3),
    C6b_forward: Number(cfg.historyTrials ?? 3),
    C7a_scroll_first: Number(cfg.scrollLatencyTrials ?? 8),
    C7b_scroll_120_20_fps: 1,
    C7c_scroll_120_60_fps: 1,
    C7d_scroll_16_60_fps: 1,
    C7e_scroll_fling_fps: 1,
    C8_text_select: Number(cfg.dragTrials ?? 5),
    C9_resize: Number(cfg.resizeTrials ?? 4),
    C10a_hover: Number(cfg.hoverTrials ?? 8),
    C10b_anim_fps: 1,
  };
}

export function classifyCharioxCarrier(metrics = {}, { kernelPort = null, relayOrigin = null, expectedCarrier = null } = {}) {
  const wsSockets = Array.isArray(metrics.wsSockets) ? metrics.wsSockets : [];
  const wsUrls = Array.isArray(metrics.wsUrls) ? metrics.wsUrls : wsSockets.map(s => s.url).filter(Boolean);
  const relayHost = relayOrigin ? new URL(relayOrigin).host : null;
  const isDirectWsUrl = u => Number.isInteger(kernelPort) && (u.includes(`127.0.0.1:${kernelPort}`) || u.includes(`localhost:${kernelPort}`));
  const isRelayWsUrl = u => Boolean(relayHost && u.includes(relayHost));

  const rtcDown = Number(metrics.rtcDownBytes ?? 0);
  const rtcUp = Number(metrics.rtcUpBytes ?? 0);
  const rtcOpen = Number(metrics.rtcOpenCount ?? 0);
  const wsDown = Number(metrics.wsDownBytes ?? 0);
  const wsUp = Number(metrics.wsUpBytes ?? 0);
  const directWsDown = wsSockets.filter(s => isDirectWsUrl(s.url ?? '')).reduce((n, s) => n + Number(s.downBytes ?? 0), 0);
  const directWsUp = wsSockets.filter(s => isDirectWsUrl(s.url ?? '')).reduce((n, s) => n + Number(s.upBytes ?? 0), 0);
  const relayWsDown = wsSockets.filter(s => isRelayWsUrl(s.url ?? '')).reduce((n, s) => n + Number(s.downBytes ?? 0), 0);
  const relayWsUp = wsSockets.filter(s => isRelayWsUrl(s.url ?? '')).reduce((n, s) => n + Number(s.upBytes ?? 0), 0);

  const usedRelayWs = wsUrls.some(isRelayWsUrl) && (wsSockets.length === 0 || relayWsDown > 0 || relayWsUp > 0);
  const rtcTotal = rtcDown + rtcUp;
  const directWsTotal = directWsDown + directWsUp;
  const relayWsTotal = relayWsDown + relayWsUp;
  const usedDirectWs = wsUrls.some(isDirectWsUrl) && (wsSockets.length === 0 || directWsTotal > 0);

  // Validate per-lane / measured-window carrier purity so a direct display stream cannot hide
  // a relay-served mirror lane or a mid-run relay fallback (and vice versa).
  const measured = metrics.measuredCarrierDelta ?? null;
  const measuredRelay = measured ? Number(measured.relayWsDown ?? 0) + Number(measured.relayWsUp ?? 0) : null;
  const measuredDirect = measured
    ? Number(measured.rtcDown ?? 0) + Number(measured.rtcUp ?? 0) + Number(measured.directWsDown ?? 0) + Number(measured.directWsUp ?? 0)
    : null;
  const cellSwitches = new Set(Array.isArray(metrics.cellCarrierSwitches) ? metrics.cellCarrierSwitches : []);
  const cellCarriers = metrics.cellCarriers && typeof metrics.cellCarriers === 'object' ? metrics.cellCarriers : null;
  let hasCleanCell = false;
  if (cellCarriers) {
    for (const [cellId, delta] of Object.entries(cellCarriers)) {
      if (!delta || typeof delta !== 'object') {
        cellSwitches.add(cellId);
        continue;
      }
      const cRelay = Number(delta.relayWsDown ?? 0) + Number(delta.relayWsUp ?? 0);
      const cRelayDataFrames = Number(delta.relayDataFrames ?? 0);
      const cDirect = Number(delta.rtcDown ?? 0) + Number(delta.rtcUp ?? 0) + Number(delta.directWsDown ?? 0) + Number(delta.directWsUp ?? 0);
      const routes = [delta.route, delta.mirrorRoute, delta.displayRoute].filter(Boolean);
      const explicitMissing = routes.some(r => r === 'missing' || r === 'unknown');
      const explicitWrong = Boolean(expectedCarrier && routes.some(r => r !== expectedCarrier));
      const explicitMixed = routes.includes('mixed') || (routes.includes('direct') && routes.includes('relay'));
      const cRelayData = cRelayDataFrames > 0 || (delta.relayDataFrames === undefined && cRelay > 2048);
      const cDirectData = cDirect > 0;
      const missingEvidence = explicitMissing || (!routes.length && !cRelayData && !cDirectData && delta.localOnly !== true);
      if (missingEvidence
        || explicitWrong
        || explicitMixed
        || (cRelayData && cDirectData)
        || (expectedCarrier === 'direct' && cRelayData)
        || (expectedCarrier === 'relay' && cDirectData)) {
        cellSwitches.add(cellId);
      } else {
        hasCleanCell = true;
      }
    }
  }

  // Whole-run carrier switch reflects run-wide measured traffic; when per-cell lane records exist
  // and clean neighboring cells passed, keep isolated route failures scoped to cell_carrier_switches.
  let carrierSwitch = false;
  let usedRtcDirect = rtcOpen > 0 && rtcTotal > 0 && (!usedRelayWs || rtcTotal > relayWsTotal);
  let measuredMissingExpected = false;
  if (measured) {
    const relayDataFrames = Number(measured.relayDataFrames ?? 0);
    const relaySubstantive = measured.relayDataFrames !== undefined ? relayDataFrames > 0 : measuredRelay > 2048;
    const directSubstantive = measuredDirect > 512;
    const scopedToFailingCells = Boolean(cellCarriers && cellSwitches.size > 0 && hasCleanCell);
    if (!scopedToFailingCells) {
      if (relaySubstantive && directSubstantive) carrierSwitch = true;
      if (expectedCarrier === 'direct' && relaySubstantive) carrierSwitch = true;
      if (expectedCarrier === 'relay' && directSubstantive) carrierSwitch = true;
    }
    if (expectedCarrier === 'direct' && measuredDirect === 0) measuredMissingExpected = true;
    if (expectedCarrier === 'relay' && measuredRelay === 0) measuredMissingExpected = true;
  } else if (usedRtcDirect && relayWsTotal > 65536) {
    // Without a per-window delta, > 64 KB on the relay WS alongside an active RTC DataChannel
    // indicates a relay-served mirror lane or a fallback rather than initial signaling.
    carrierSwitch = true;
  }

  let carrier = carrierSwitch
    ? 'mixed'
    : measuredMissingExpected
      ? 'unknown'
      : (usedRtcDirect || usedDirectWs ? 'direct' : usedRelayWs ? 'relay' : 'unknown');
  const transport = carrierSwitch
    ? 'mixed-direct-relay'
    : measuredMissingExpected
      ? 'unknown'
      : usedRtcDirect
        ? 'webrtc-datachannel'
        : usedDirectWs
          ? 'direct-ws'
          : usedRelayWs
            ? 'relay-ws'
            : 'unknown';
  const totalDown = wsDown + rtcDown;
  const totalUp = wsUp + rtcUp;
  const activeDown = usedRtcDirect
    ? rtcDown + directWsDown
    : usedDirectWs
      ? (wsSockets.length ? directWsDown : wsDown)
      : usedRelayWs
        ? (wsSockets.length ? relayWsDown : wsDown)
        : totalDown;
  const activeUp = usedRtcDirect
    ? rtcUp + directWsUp
    : usedDirectWs
      ? (wsSockets.length ? directWsUp : wsUp)
      : usedRelayWs
        ? (wsSockets.length ? relayWsUp : wsUp)
        : totalUp;

  return {
    carrier,
    transport,
    carrier_switch: carrierSwitch,
    cell_carrier_switches: [...cellSwitches],
    bytes: {
      ws_down: wsDown,
      ws_up: wsUp,
      rtc_down: rtcDown,
      rtc_up: rtcUp,
      relay_ws_down: relayWsDown,
      relay_ws_up: relayWsUp,
      direct_ws_down: directWsDown,
      direct_ws_up: directWsUp,
      active_down: activeDown,
      active_up: activeUp,
      total_down: totalDown,
      total_up: totalUp,
    },
  };
}

function normalizeTargetUrl(raw) {
  try {
    const u = new URL(String(raw));
    u.hash = '';
    return u.href;
  } catch {
    return String(raw ?? '').trim();
  }
}

export function isMirrorPageSettled(info, expectedTarget, preferMirror = true) {
  if (!info || typeof info.url !== 'string' || !info.url) return false;
  if (expectedTarget) {
    const isFullUrl = /^https?:\/\//i.test(expectedTarget);
    const urlMatches = isFullUrl
      ? normalizeTargetUrl(info.url) === normalizeTargetUrl(expectedTarget)
      : info.url.includes(expectedTarget);
    if (!urlMatches) return false;
  }
  if (info.mode === 'mirror') {
    const docId = typeof info.docId === 'string' && info.docId.trim() ? info.docId.trim() : null;
    const mirrorDoc = typeof info.mirrorDocument === 'string' && info.mirrorDocument.trim() ? info.mirrorDocument.trim() : null;
    return Boolean(info.hasBody && info.mirrorSequence && docId && mirrorDoc && mirrorDoc === docId);
  }
  if (info.mode === 'video' && !preferMirror) return true;
  return false;
}

// Self-contained per-lane carrier observer shared directly by probe-chariox.mjs (via addInitScript) and unit tests.
// Counters are strictly monotonic; local-auth:* authorization/renewal frames are isolated from mirror/display lanes.
export function createCarrierObserver({ kernelPort = null, relayOrigin = null, now = () => Date.now() } = {}) {
  const decoder = new TextDecoder('utf-8');
  let relayHost = null;
  try { relayHost = relayOrigin ? new URL(relayOrigin).host : null; } catch {}
  const isDirectUrl = u => Number.isInteger(kernelPort) && (u.includes(`127.0.0.1:${kernelPort}`) || u.includes(`localhost:${kernelPort}`));
  const isRelayUrl = u => Boolean(relayHost && u.includes(relayHost));
  const byteLen = data => {
    if (typeof data === 'string') return data.length;
    if (data && typeof data.byteLength === 'number') return data.byteLength;
    if (data && typeof data.size === 'number') return data.size;
    return 0;
  };
  const toUint8 = data => {
    if (data instanceof Uint8Array) return data;
    if (data instanceof ArrayBuffer) return new Uint8Array(data);
    if (ArrayBuffer.isView(data)) return new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    return null;
  };
  const wireToLogical = new Map();
  const pageDisplaySubs = new Map();
  let latestPageSubId = null;
  const isPageDisplaySub = subId => Boolean(subId) && !subId.startsWith('kb-chrome:');
  const ensurePageSub = logicalId => {
    let rec = pageDisplaySubs.get(logicalId);
    if (!rec) { rec = { relay: 0, direct: 0 }; pageDisplaySubs.set(logicalId, rec); }
    latestPageSubId = logicalId;
    return rec;
  };
  const classifyText = (text, outbound = false) => {
    const kindMatch = text.match(/"kind"\s*:\s*"([^"]+)"/i);
    const kind = kindMatch ? kindMatch[1].toLowerCase() : null;
    if (kind === 'client_subscribe') {
      const scopeMatch = text.match(/"subscription_scope"\s*:\s*"([^"]+)"/);
      const subMatch = text.match(/"subscription_id"\s*:\s*"([^"]+)"/);
      const sessionMatch = text.match(/"session_id"\s*:\s*"([^"]+)"/);
      const scope = scopeMatch?.[1];
      if ((scope === 'kernel_browser_display' || scope === 'kernel_browser_display_resume') && subMatch && isPageDisplaySub(subMatch[1])) {
        const logicalId = sessionMatch?.[1] || subMatch[1];
        wireToLogical.set(subMatch[1], logicalId);
        ensurePageSub(logicalId);
      }
      // Registration control frames alone never satisfy delivered display pixel evidence.
      return null;
    }
    if (kind === 'client_unsubscribe') {
      const subMatch = text.match(/"subscription_id"\s*:\s*"([^"]+)"/);
      if (subMatch) wireToLogical.delete(subMatch[1]);
      return null;
    }
    if (kind === 'client_event' || kind === 'daemon_event') {
      if (outbound) return null;
      const subMatch = text.match(/"subscription_id"\s*:\s*"([^"]+)"/);
      const evMatch = text.match(/"event_id"\s*:\s*(\d+)/);
      const seqMatch = text.match(/"sequence"\s*:\s*(\d+)/);
      const logicalId = subMatch?.[1] ? wireToLogical.get(subMatch[1]) : null;
      const eventId = evMatch ? Number(evMatch[1]) : null;
      const sequence = seqMatch ? Number(seqMatch[1]) : null;
      return logicalId ? { lane: 'display', subId: logicalId, eventId, sequence } : null;
    }
    if (kind === 'client_request' || kind === 'client_response') {
      const m = text.match(/"request_id"\s*:\s*"([^"]+)"/);
      const reqId = m ? m[1] : '';
      if (reqId.startsWith('local-auth:')) return { lane: 'auth' };
      if (reqId.startsWith('kb-display-ctl:')) return null;
      if (reqId.startsWith('kb-mirror:')) return { lane: 'mirror' };
      return null;
    }
    return null;
  };
  const classifyBinaryPayload = (bytes, outbound = false) => {
    if (!bytes || bytes.length === 0) return null;
    // Relay v96/v98 opaque binary event: CXR1 (67,88,82,49) + uint32BE headerLen + UTF-8 JSON header
    if (bytes.length >= 8 && bytes[0] === 67 && bytes[1] === 88 && bytes[2] === 82 && bytes[3] === 49) {
      if (outbound) return null;
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const hlen = view.getUint32(4);
      if (hlen >= 2 && 8 + hlen <= bytes.length) {
        try {
          const header = JSON.parse(decoder.decode(bytes.subarray(8, 8 + hlen)));
          const logicalId = wireToLogical.get(String(header?.subscription_id ?? ''));
          const eventId = Number.isFinite(Number(header?.event_id)) ? Number(header.event_id) : null;
          const sequence = Number.isFinite(Number(header?.sequence)) ? Number(header.sequence) : null;
          return logicalId ? { lane: 'display', subId: logicalId, eventId, sequence } : null;
        } catch {}
      }
      return null;
    }
    // Relay v98 opaque binary response: CXR2 (67,88,82,50) + uint32BE headerLen + UTF-8 JSON header
    if (bytes.length >= 8 && bytes[0] === 67 && bytes[1] === 88 && bytes[2] === 82 && bytes[3] === 50) {
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const hlen = view.getUint32(4);
      if (hlen >= 2 && 8 + hlen <= bytes.length) {
        try {
          const header = JSON.parse(decoder.decode(bytes.subarray(8, 8 + hlen)));
          const reqId = String(header?.request_id ?? '');
          if (reqId.startsWith('local-auth:')) return { lane: 'auth' };
          if (reqId.startsWith('kb-display-ctl:')) return null;
          if (reqId.startsWith('kb-mirror:')) return { lane: 'mirror' };
        } catch {}
      }
      return null;
    }
    return null;
  };
  const classifyWsBinary = (data, outbound = false) => {
    const bytes = toUint8(data);
    if (!bytes || bytes.length === 0) return null;
    // Relay chunked binary frame: CXB1 (67,88,66,49) + id(4) + offset(4) + total(4) + payload
    if (bytes.length >= 16 && bytes[0] === 67 && bytes[1] === 88 && bytes[2] === 66 && bytes[3] === 49) {
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const offset = view.getUint32(8);
      if (offset > 0) return null; // Already classified at offset 0.
      return classifyBinaryPayload(bytes.subarray(16), outbound);
    }
    return classifyBinaryPayload(bytes, outbound);
  };
  const state = {
    wsDownBytes: 0,
    wsUpBytes: 0,
    wsUrls: [],
    wsSockets: [],
    relayWsDown: 0,
    relayWsUp: 0,
    relayAuthFrames: 0,
    relayMirrorFrames: 0,
    relayDisplayFrames: 0,
    directWsDown: 0,
    directWsUp: 0,
    directMirrorFrames: 0,
    directDisplayFrames: 0,
    rtcDownBytes: 0,
    rtcUpBytes: 0,
    rtcOpenCount: 0,
    rtcCloseCount: 0,
    rtcLabels: [],
  };
  const sockets = new Map();
  const channels = new Map();
  const displayEvents = [];
  let nextId = 1;
  const concatBytes = parts => {
    let total = 0;
    for (const p of parts) total += p.length;
    const out = new Uint8Array(total);
    let pos = 0;
    for (const p of parts) { out.set(p, pos); pos += p.length; }
    return out;
  };
  const bumpLane = (isRelay, isDirect, info) => {
    const lane = typeof info === 'string' ? info : info?.lane;
    const subId = typeof info === 'object' ? info?.subId : null;
    const eventId = typeof info === 'object' && Number.isFinite(info?.eventId) ? info.eventId : null;
    const sequence = typeof info === 'object' && Number.isFinite(info?.sequence) ? info.sequence : null;
    if (!lane) return;
    if (isRelay) {
      if (lane === 'auth') state.relayAuthFrames++;
      else if (lane === 'mirror') state.relayMirrorFrames++;
      else if (lane === 'display') {
        state.relayDisplayFrames++;
        if (subId && pageDisplaySubs.has(subId)) {
          pageDisplaySubs.get(subId).relay++;
          displayEvents.push({ at: now(), transport: 'relay', subId, eventId, sequence });
          if (displayEvents.length > 4096) displayEvents.shift();
        }
      }
    } else if (isDirect) {
      if (lane === 'mirror') state.directMirrorFrames++;
      else if (lane === 'display') {
        state.directDisplayFrames++;
        if (subId && pageDisplaySubs.has(subId)) {
          pageDisplaySubs.get(subId).direct++;
          displayEvents.push({ at: now(), transport: 'direct', subId, eventId, sequence });
          if (displayEvents.length > 4096) displayEvents.shift();
        }
      }
    }
  };
  return {
    state,
    onWsOpen(url = '') {
      const id = nextId++;
      const sock = { url, downBytes: 0, upBytes: 0, isRelay: isRelayUrl(url), isDirect: isDirectUrl(url) };
      sockets.set(id, sock);
      if (url && state.wsUrls.length < 64) state.wsUrls.push(url);
      if (state.wsSockets.length < 512) state.wsSockets.push(sock);
      return id;
    },
    onWsFrame(id, data, outbound) {
      const sock = sockets.get(id);
      if (!sock) return;
      const len = byteLen(data);
      if (outbound) {
        state.wsUpBytes += len;
        sock.upBytes += len;
        if (sock.isRelay) state.relayWsUp += len;
        else if (sock.isDirect) state.directWsUp += len;
      } else {
        state.wsDownBytes += len;
        sock.downBytes += len;
        if (sock.isRelay) state.relayWsDown += len;
        else if (sock.isDirect) state.directWsDown += len;
      }
      const lane = typeof data === 'string' ? classifyText(data, outbound) : classifyWsBinary(data, outbound);
      bumpLane(sock.isRelay, sock.isDirect, lane);
    },
    onRtcOpen(label = '') {
      const id = nextId++;
      channels.set(id, { label, outParts: [], inParts: [] });
      state.rtcOpenCount++;
      if (label && state.rtcLabels.length < 64) state.rtcLabels.push(label);
      return id;
    },
    onRtcClose(id) {
      if (!channels.has(id)) return;
      state.rtcCloseCount++;
    },
    onRtcFrame(id, data, outbound) {
      const ch = channels.get(id);
      if (!ch) return;
      const len = byteLen(data);
      if (outbound) state.rtcUpBytes += len;
      else state.rtcDownBytes += len;
      if (typeof data === 'string') {
        bumpLane(false, true, classifyText(data, outbound));
        return;
      }
      const bytes = toUint8(data);
      if (!bytes || bytes.length === 0) return;
      // DataChannelSocket framing: 0=LAST, 1=MORE, 2=PING, 3=PONG
      const kind = bytes[0];
      if (kind === 2 || kind === 3) return;
      if (kind !== 0 && kind !== 1) return;
      const parts = outbound ? ch.outParts : ch.inParts;
      parts.push(bytes.subarray(1));
      if (kind === 0) {
        const assembled = concatBytes(parts);
        parts.length = 0;
        if (assembled.length === 0) return;
        let lane = null;
        try { lane = classifyText(decoder.decode(assembled), outbound); } catch {}
        if (!lane) lane = classifyBinaryPayload(assembled, outbound);
        bumpLane(false, true, lane);
      }
    },
    displayWindow(startMs, endMs, subSpec = []) {
      const windows = [];
      const presentedList = [];
      const prevEndBySub = new Map();
      if (Number.isFinite(startMs) && Number.isFinite(endMs) && Array.isArray(subSpec)) {
        for (const item of subSpec) {
          if (typeof item === 'string' && item) {
            windows.push({ subId: item, lo: startMs, hi: endMs, rawStartMs: startMs, activatedByPresentation: false, prevEndMs: -Infinity, exactPresentedOnly: false });
          } else if (item && typeof item === 'object' && typeof item.subId === 'string' && item.subId) {
            const rawStartMs = Number.isFinite(item.startMs) ? item.startMs : startMs;
            const rawEndMs = Number.isFinite(item.endMs) ? item.endMs : endMs;
            const prevEndMs = prevEndBySub.get(item.subId) ?? -Infinity;
            if (rawEndMs > prevEndMs) prevEndBySub.set(item.subId, rawEndMs);
            const exactPresentedOnly = Array.isArray(item.presentedFrames);
            if (exactPresentedOnly) {
              for (const pf of item.presentedFrames) {
                if (!pf || typeof pf !== 'object') continue;
                const pfAt = Number.isFinite(pf.at) ? pf.at : rawStartMs;
                if (pfAt < startMs || pfAt > endMs) continue;
                presentedList.push({
                  subId: typeof pf.subId === 'string' && pf.subId ? pf.subId : item.subId,
                  eventId: Number.isFinite(Number(pf.eventId)) ? Number(pf.eventId) : null,
                  sequence: Number.isFinite(Number(pf.sequence)) ? Number(pf.sequence) : null,
                  at: pfAt,
                });
              }
            }
            const lo = Math.max(startMs, rawStartMs);
            const hi = Math.min(endMs, rawEndMs);
            if (lo <= hi && !exactPresentedOnly) {
              windows.push({
                subId: item.subId,
                lo,
                hi,
                rawStartMs,
                activatedByPresentation: Boolean(item.activatedByPresentation),
                prevEndMs,
                exactPresentedOnly: false,
              });
            }
          }
        }
      }
      let relayDisplayFrames = 0;
      let directDisplayFrames = 0;
      const counted = new Set();
      // Exact presentation attribution (used by full-page fallback video): join each frame
      // actually drawn on the canvas inside [startMs, endMs] to its inbound wire event by
      // (subId, eventId) or (subId, sequence), so queued-for-decode frames on another carrier
      // or negotiated-but-unpresented reconnects are never miscredited.
      for (const pf of presentedList) {
        let idx = -1;
        if (pf.eventId !== null) {
          for (let i = displayEvents.length - 1; i >= 0; i--) {
            const ev = displayEvents[i];
            if (ev.subId === pf.subId && ev.eventId === pf.eventId && ev.at <= pf.at) { idx = i; break; }
          }
        }
        if (idx < 0 && pf.sequence !== null) {
          for (let i = displayEvents.length - 1; i >= 0; i--) {
            const ev = displayEvents[i];
            if (ev.subId === pf.subId && ev.sequence === pf.sequence && ev.at <= pf.at) { idx = i; break; }
          }
        }
        if (idx >= 0 && !counted.has(idx)) {
          counted.add(idx);
          const ev = displayEvents[idx];
          if (ev.transport === 'relay') relayDisplayFrames++;
          else if (ev.transport === 'direct') directDisplayFrames++;
        }
      }
      if (windows.length > 0) {
        for (let i = 0; i < displayEvents.length; i++) {
          if (counted.has(i)) continue;
          const ev = displayEvents[i];
          if (ev.at < startMs || ev.at > endMs) continue;
          const active = windows.some(w => w.subId === ev.subId && ev.at >= w.lo && ev.at <= w.hi);
          if (!active) continue;
          counted.add(i);
          if (ev.transport === 'relay') relayDisplayFrames++;
          else if (ev.transport === 'direct') directDisplayFrames++;
        }
        for (const w of windows) {
          if (!w.activatedByPresentation || w.rawStartMs < startMs || w.rawStartMs > endMs) continue;
          for (let i = displayEvents.length - 1; i >= 0; i--) {
            const ev = displayEvents[i];
            if (ev.subId !== w.subId) continue;
            if (ev.at > w.rawStartMs) continue;
            if (ev.at <= w.prevEndMs) break;
            if (!counted.has(i)) {
              counted.add(i);
              if (ev.transport === 'relay') relayDisplayFrames++;
              else if (ev.transport === 'direct') directDisplayFrames++;
            }
            break;
          }
        }
      }
      return { relayDisplayFrames, directDisplayFrames };
    },
    snapshot(paintMode = null, { displaySubId = null, displaySubIds = null, requireExplicitDisplayId = false } = {}) {
      const subCounts = {};
      for (const [id, c] of pageDisplaySubs) subCounts[id] = { relay: c.relay, direct: c.direct };
      const trackedIds = Array.isArray(displaySubIds)
        ? [...new Set(displaySubIds.filter(Boolean))]
        : (displaySubId ? [displaySubId] : []);
      return {
        relayWsDown: state.relayWsDown,
        relayWsUp: state.relayWsUp,
        relayAuthFrames: state.relayAuthFrames,
        relayMirrorFrames: state.relayMirrorFrames,
        relayDisplayFrames: state.relayDisplayFrames,
        relayDataFrames: state.relayMirrorFrames + state.relayDisplayFrames,
        directWsDown: state.directWsDown,
        directWsUp: state.directWsUp,
        directMirrorFrames: state.directMirrorFrames,
        directDisplayFrames: state.directDisplayFrames,
        pageDisplaySubs: subCounts,
        activeDisplaySubId: displaySubId ?? (requireExplicitDisplayId ? null : latestPageSubId),
        trackedDisplaySubIds: trackedIds,
        requireExplicitDisplayId,
        rtcDown: state.rtcDownBytes,
        rtcUp: state.rtcUpBytes,
        rtcOpen: state.rtcOpenCount,
        rtcCloseCount: state.rtcCloseCount,
        paintMode,
      };
    },
  };
}

export function buildCellCarrierRecord(before, after, { localOnly = false, mirrorUsed = true, displayUsed = false, displaySubId = null, displaySubIds = null, displayWindow = null, requireDisplayWindow = false } = {}) {
  if (!before || !after) {
    return { route: 'missing', mirrorRoute: 'missing', displayRoute: 'missing' };
  }
  const relayWsDown = Math.max(0, Number(after.relayWsDown ?? 0) - Number(before.relayWsDown ?? 0));
  const relayWsUp = Math.max(0, Number(after.relayWsUp ?? 0) - Number(before.relayWsUp ?? 0));
  const relayAuthFrames = Math.max(0, Number(after.relayAuthFrames ?? 0) - Number(before.relayAuthFrames ?? 0));
  const relayMirrorFrames = Math.max(0, Number(after.relayMirrorFrames ?? after.relayDataFrames ?? 0) - Number(before.relayMirrorFrames ?? before.relayDataFrames ?? 0));
  const explicitIds = new Set([
    ...(Array.isArray(displaySubIds) ? displaySubIds : []),
    ...(displaySubId ? [displaySubId] : []),
    ...(Array.isArray(before.trackedDisplaySubIds) ? before.trackedDisplaySubIds : []),
    ...(Array.isArray(after.trackedDisplaySubIds) ? after.trackedDisplaySubIds : []),
  ].filter(Boolean));
  const requireExplicit = Boolean(before.requireExplicitDisplayId || after.requireExplicitDisplayId);
  const fallbackId = !requireExplicit ? (after.activeDisplaySubId ?? null) : null;
  if (explicitIds.size === 0 && fallbackId) explicitIds.add(fallbackId);
  let relayDisplayFrames = Math.max(0, Number(after.relayDisplayFrames ?? 0) - Number(before.relayDisplayFrames ?? 0));
  let directDisplayFrames = Math.max(0, Number(after.directDisplayFrames ?? 0) - Number(before.directDisplayFrames ?? 0));
  if (displayWindow && typeof displayWindow === 'object') {
    relayDisplayFrames = Math.max(0, Number(displayWindow.relayDisplayFrames ?? 0));
    directDisplayFrames = Math.max(0, Number(displayWindow.directDisplayFrames ?? 0));
  } else if (requireDisplayWindow) {
    relayDisplayFrames = 0;
    directDisplayFrames = 0;
  } else if (after.pageDisplaySubs && typeof after.pageDisplaySubs === 'object') {
    if (explicitIds.size > 0) {
      relayDisplayFrames = 0;
      directDisplayFrames = 0;
      for (const id of explicitIds) {
        const afterSub = after.pageDisplaySubs[id] ?? { relay: 0, direct: 0 };
        const beforeSub = before.pageDisplaySubs?.[id] ?? { relay: 0, direct: 0 };
        relayDisplayFrames += Math.max(0, Number(afterSub.relay ?? 0) - Number(beforeSub.relay ?? 0));
        directDisplayFrames += Math.max(0, Number(afterSub.direct ?? 0) - Number(beforeSub.direct ?? 0));
      }
    } else if (requireExplicit) {
      relayDisplayFrames = 0;
      directDisplayFrames = 0;
    }
  }
  const relayDataFrames = relayMirrorFrames + relayDisplayFrames;
  const directWsDown = Math.max(0, Number(after.directWsDown ?? 0) - Number(before.directWsDown ?? 0));
  const directWsUp = Math.max(0, Number(after.directWsUp ?? 0) - Number(before.directWsUp ?? 0));
  const directMirrorFrames = Math.max(0, Number(after.directMirrorFrames ?? 0) - Number(before.directMirrorFrames ?? 0));
  const rtcDown = Math.max(0, Number(after.rtcDown ?? 0) - Number(before.rtcDown ?? 0));
  const rtcUp = Math.max(0, Number(after.rtcUp ?? 0) - Number(before.rtcUp ?? 0));
  const rtcCloseDelta = Math.max(0, Number(after.rtcCloseCount ?? 0) - Number(before.rtcCloseCount ?? 0));
  const directTotal = directWsDown + directWsUp + rtcDown + rtcUp;
  const hasDirectLaneCounters = after.directMirrorFrames !== undefined || after.directDisplayFrames !== undefined;
  const hasRelayMirror = relayMirrorFrames > 0 || (after.relayMirrorFrames === undefined && after.relayDataFrames === undefined && relayWsDown + relayWsUp > 2048);
  const hasRelayDisplay = relayDisplayFrames > 0;
  const hasRelayLane = hasRelayMirror || hasRelayDisplay;
  const hasDirectMirror = hasDirectLaneCounters ? directMirrorFrames > 0 : directTotal > 0;
  const hasDirectDisplay = hasDirectLaneCounters ? directDisplayFrames > 0 : directTotal > 0;
  const hasDirectLane = hasDirectMirror || hasDirectDisplay;
  const laneRoute = (hasRelay, hasDirect) => (
    localOnly
      ? (after.rtcOpen > 0 && rtcCloseDelta === 0 && !hasRelay ? 'direct' : hasRelay ? 'relay' : after.rtcOpen > 0 ? 'direct' : 'relay')
      : (hasRelay && hasDirect) || (rtcCloseDelta > 0 && hasRelay)
        ? 'mixed'
        : hasDirect
          ? 'direct'
          : hasRelay
            ? 'relay'
            : 'missing'
  );
  const mirrorRoute = mirrorUsed ? laneRoute(hasRelayMirror, hasDirectMirror) : undefined;
  const displayRoute = displayUsed ? laneRoute(hasRelayDisplay, hasDirectDisplay) : undefined;
  const route = laneRoute(hasRelayLane, hasDirectLane);
  return {
    relayWsDown,
    relayWsUp,
    relayAuthFrames,
    relayDataFrames,
    relayMirrorFrames,
    relayDisplayFrames,
    directWsDown,
    directWsUp,
    directMirrorFrames,
    directDisplayFrames,
    rtcDown,
    rtcUp,
    route,
    ...(mirrorRoute ? { mirrorRoute } : {}),
    ...(displayRoute ? { displayRoute } : {}),
    ...(localOnly ? { localOnly: true } : {}),
  };
}

export async function waitSettledWidth({
  readWidth,
  readAckWidth = null,
  readHeight = null,
  readAckHeight = null,
  wantW,
  wantH = null,
  prevW = null,
  tolerancePx = 160,
  settleMs = 350,
  pollMs = 50,
  timeoutMs = 8000,
  sleep = ms => new Promise(r => setTimeout(r, ms)),
  now = () => Date.now(),
}) {
  const deadline = now() + timeoutMs;
  let stableKey = null;
  let stableSince = 0;
  while (now() < deadline) {
    const ackW = readAckWidth ? await readAckWidth() : null;
    const ackH = readAckHeight ? await readAckHeight() : null;
    const curW = await readWidth();
    const curH = readHeight ? await readHeight() : null;
    let matchesW = false;
    if (readAckWidth) {
      // Bind directly to the server/kernel-acknowledged width (supporting capped panes and rejecting transient widths).
      matchesW = Number.isFinite(ackW) && ackW >= 400
        && Number.isFinite(curW) && curW === ackW
        && (prevW === null || Math.abs(curW - prevW) > 100);
    } else {
      matchesW = Number.isFinite(curW)
        && Math.abs(curW - wantW) <= tolerancePx
        && (prevW === null || Math.abs(curW - prevW) > 100);
    }
    let matchesH = true;
    if (readAckHeight) {
      matchesH = Number.isFinite(ackH) && ackH >= 200
        && Number.isFinite(curH) && curH === ackH;
    } else if (readHeight && Number.isFinite(wantH)) {
      matchesH = Number.isFinite(curH) && Math.abs(curH - wantH) <= tolerancePx;
    }
    if (matchesW && matchesH) {
      const key = `${curW}x${readHeight || readAckHeight ? curH : ''}`;
      if (stableKey === key && now() - stableSince >= settleMs) return curW;
      if (stableKey !== key) { stableKey = key; stableSince = now(); }
    } else {
      stableKey = null;
    }
    await sleep(pollMs);
  }
  return null;
}

// Confirm source geometry (width and, when tracked, height) stays identical before, during, and briefly after capturing a C9 reference PNG; recapture on delayed reflow.
export async function captureSettledReference({
  readWidth,
  readAckWidth = null,
  readHeight = null,
  readAckHeight = null,
  capture,
  wantW,
  wantH = null,
  prevW = null,
  tolerancePx = 160,
  settleMs = 350,
  postWaitMs = 500,
  postConfirmMs = 150,
  pollMs = 50,
  timeoutMs = 10000,
  sleep = ms => new Promise(r => setTimeout(r, ms)),
  now = () => Date.now(),
}) {
  const deadline = now() + timeoutMs;
  const checkHeight = Boolean(readHeight || readAckHeight);
  while (now() < deadline) {
    const remaining = Math.max(pollMs, deadline - now());
    const settledW = await waitSettledWidth({ readWidth, readAckWidth, readHeight, readAckHeight, wantW, wantH, prevW, tolerancePx, settleMs, pollMs, timeoutMs: remaining, sleep, now });
    if (settledW === null) return null;
    const settledH = readHeight ? await readHeight() : (readAckHeight ? await readAckHeight() : null);
    if (checkHeight && !Number.isFinite(settledH)) continue;
    if (postWaitMs > 0) await sleep(postWaitMs);
    const beforeCaptureW = await readWidth();
    const beforeAckW = readAckWidth ? await readAckWidth() : settledW;
    const beforeCaptureH = readHeight ? await readHeight() : settledH;
    const beforeAckH = readAckHeight ? await readAckHeight() : settledH;
    if (beforeCaptureW !== settledW || beforeAckW !== settledW) continue;
    if (checkHeight && (beforeCaptureH !== settledH || beforeAckH !== settledH)) continue;
    const file = await capture();
    const afterCaptureW = await readWidth();
    const afterAckW = readAckWidth ? await readAckWidth() : settledW;
    const afterCaptureH = readHeight ? await readHeight() : settledH;
    const afterAckH = readAckHeight ? await readAckHeight() : settledH;
    if (afterCaptureW !== beforeCaptureW || afterAckW !== beforeCaptureW) continue;
    if (checkHeight && (afterCaptureH !== beforeCaptureH || afterAckH !== beforeCaptureH)) continue;
    if (postConfirmMs > 0) {
      await sleep(postConfirmMs);
      const confirmedW = await readWidth();
      const confirmedAckW = readAckWidth ? await readAckWidth() : settledW;
      const confirmedH = readHeight ? await readHeight() : settledH;
      const confirmedAckH = readAckHeight ? await readAckHeight() : settledH;
      if (confirmedW !== afterCaptureW || confirmedAckW !== afterCaptureW) continue;
      if (checkHeight && (confirmedH !== afterCaptureH || confirmedAckH !== afterCaptureH)) continue;
    }
    return { width: afterCaptureW, ...(checkHeight ? { height: afterCaptureH } : {}), file };
  }
  return null;
}

export function validateResizeTransition({ beforeW, afterW, expectedStartW, expectedEndW, beforeH = null, afterH = null, expectedStartH = null, expectedEndH = null, ackW = null, ackH = null, tolerancePx = 40 } = {}) {
  if (!Number.isFinite(beforeW) || !Number.isFinite(afterW) || !Number.isFinite(expectedStartW) || !Number.isFinite(expectedEndW)) {
    return false;
  }
  if (Math.abs(beforeW - expectedStartW) > tolerancePx) return false;
  if (Number.isFinite(expectedStartH) && (!Number.isFinite(beforeH) || Math.abs(beforeH - expectedStartH) > tolerancePx)) return false;
  if (Number.isFinite(ackW) && afterW !== ackW) return false;
  if (!Number.isFinite(ackW) && Math.abs(afterW - expectedEndW) > tolerancePx) return false;
  // When an explicit acknowledged height is present, missing or mismatched afterH must fail.
  if (Number.isFinite(ackH) && (!Number.isFinite(afterH) || afterH !== ackH)) return false;
  if (!Number.isFinite(ackH) && Number.isFinite(expectedEndH) && (!Number.isFinite(afterH) || Math.abs(afterH - expectedEndH) > tolerancePx)) return false;
  const widthMoved = Math.abs(afterW - beforeW) > 100;
  const heightMoved = Number.isFinite(beforeH) && Number.isFinite(afterH) && Math.abs(afterH - beforeH) > 80;
  return widthMoved || heightMoved;
}

export function parseSelkiesStreamResolution(raw, dpr = 1, expectedDisplayId = 'primary') {
  if (typeof raw !== 'string' || !raw.startsWith('{')) return null;
  let obj;
  try { obj = JSON.parse(raw); } catch { return null; }
  if (!obj || obj.type !== 'stream_resolution') return null;
  const disp = obj.displayId || 'primary';
  if (disp !== expectedDisplayId) return null;
  const physW = parseInt(obj.width, 10);
  const physH = parseInt(obj.height, 10);
  if (!Number.isFinite(physW) || !Number.isFinite(physH) || physW <= 0 || physH <= 0) return null;
  const scale = Number.isFinite(dpr) && dpr > 0 ? dpr : 1;
  return {
    physicalWidth: physW,
    physicalHeight: physH,
    width: Math.round(physW / scale),
    height: Math.round(physH / scale),
  };
}

// PhysicalPixels enforces <= 512 physical px per axis; size CSS ROIs against actual viewer DPR.
export function clampPhysicalRoi(roi, dpr = 1, maxPhysicalPx = 500) {
  const scale = Number.isFinite(dpr) && dpr > 0 ? dpr : 1;
  const maxCss = Math.max(16, Math.floor(maxPhysicalPx / scale));
  return {
    x: Math.round(roi.x),
    y: Math.round(roi.y),
    width: Math.max(16, Math.min(maxCss, Math.round(roi.width))),
    height: Math.max(16, Math.min(maxCss, Math.round(roi.height))),
  };
}

export function evaluateResizeSample(pixelResult, reflow) {
  if (!reflow?.confirmed || !Number.isFinite(pixelResult?.latency_ms)) return null;
  if (pixelResult?.matched_target === false) return null;
  // Reject a crop match that occurred while the layout was still proven not to have reached the acknowledged target size.
  if (Number.isFinite(reflow?.lastNotAtTargetMs) && pixelResult.latency_ms < reflow.lastNotAtTargetMs) return null;
  return pixelResult.latency_ms;
}

// Select the first presented pixel match at or after confirmed source/acknowledged layout completion,
// ignoring earlier intermediate crop matches without discarding valid later paints.
// On a local-layout DOM mirror (`allowAlreadySettled: true`), if local CSS already painted the exact
// final settled layout before the kernel layout_delta arrived, require timestamped target continuity
// (`targetIntervals`) proving the pixels continuously matched the target at `presentedAfterConfirmAt`
// and remained unbroken through the end of the trial (`settledAtEnd: true`).
export function selectPostLayoutResizeSample(matches, t0, reflow, { allowAlreadySettled = false, settledAtEnd = false, targetIntervals = null } = {}) {
  if (!reflow?.confirmed || !Number.isFinite(reflow?.confirmedAt) || !Number.isFinite(t0) || !Array.isArray(matches)) {
    return null;
  }
  const hit = matches.find(m => Number.isFinite(m?.at) && m.at >= reflow.confirmedAt);
  if (hit) return Math.max(0, hit.at - t0);
  if (
    allowAlreadySettled &&
    settledAtEnd &&
    matches.length > 0 &&
    Number.isFinite(reflow.presentedAfterConfirmAt) &&
    reflow.presentedAfterConfirmAt >= reflow.confirmedAt &&
    Array.isArray(targetIntervals) &&
    targetIntervals.length > 0
  ) {
    const finalInterval = targetIntervals[targetIntervals.length - 1];
    if (
      Number.isFinite(finalInterval?.start) &&
      Number.isFinite(finalInterval?.end) &&
      finalInterval.start <= reflow.presentedAfterConfirmAt &&
      finalInterval.end >= reflow.presentedAfterConfirmAt
    ) {
      return Math.max(0, reflow.presentedAfterConfirmAt - t0);
    }
  }
  return null;
}

export function percentile(values, p) {
  const clean = values.filter(Number.isFinite).slice().sort((a, b) => a - b);
  if (!clean.length) return null;
  const idx = Math.min(clean.length - 1, Math.max(0, Math.ceil((p / 100) * clean.length) - 1));
  return clean[idx];
}

export function summarize(values) {
  const clean = values.filter(Number.isFinite).slice().sort((a, b) => a - b);
  if (!clean.length) return { count: 0, min: null, p50: null, p95: null, max: null };
  return {
    count: clean.length,
    min: clean[0],
    p50: percentile(clean, 50),
    p95: percentile(clean, 95),
    max: clean[clean.length - 1],
  };
}

export function compareCell(spec, cRuns, sRuns, checks = {}) {
  const cAll = cRuns.flat().filter(Number.isFinite);
  const sAll = sRuns.flat().filter(Number.isFinite);
  const cAgg = summarize(cAll);
  const sAgg = summarize(sAll);
  const cRunP50s = cRuns.map(r => percentile(r, 50)).filter(Number.isFinite);
  const sRunP50s = sRuns.map(r => percentile(r, 50)).filter(Number.isFinite);
  const cRunP95s = cRuns.map(r => percentile(r, 95)).filter(Number.isFinite);
  const sRunP95s = sRuns.map(r => percentile(r, 95)).filter(Number.isFinite);

  const expectedTrialsPerRun = Number(checks.expectedTrialsPerRun ?? 0);
  const pairedRuns = Math.min(cRuns.length, sRuns.length);
  const expectedRuns = Number(checks.expectedRuns ?? pairedRuns);
  const minPairedRuns = Number(checks.minPairedRuns ?? expectedRuns);
  const cAttempts = expectedTrialsPerRun > 0 ? expectedTrialsPerRun * cRuns.length : cAgg.count;
  const sAttempts = expectedTrialsPerRun > 0 ? expectedTrialsPerRun * sRuns.length : sAgg.count;
  const cFailedTrials = Math.max(0, cAttempts - cAgg.count);
  const sFailedTrials = Math.max(0, sAttempts - sAgg.count);
  const completePairs = Array.from({ length: pairedRuns }, (_, i) => {
    const cCount = (cRuns[i] ?? []).filter(Number.isFinite).length;
    const sCount = (sRuns[i] ?? []).filter(Number.isFinite).length;
    return expectedTrialsPerRun > 0 ? cCount >= expectedTrialsPerRun && sCount >= expectedTrialsPerRun : cCount > 0 && sCount > 0;
  }).filter(Boolean).length;

  const incompleteReasons = [];
  if (pairedRuns < minPairedRuns || completePairs < minPairedRuns) {
    incompleteReasons.push(`complete_pairs=${completePairs}/${minPairedRuns}`);
  }
  if (cFailedTrials > 0) incompleteReasons.push(`chariox_missing_trials=${cFailedTrials}/${cAttempts}`);
  if (sFailedTrials > 0) incompleteReasons.push(`selkies_missing_trials=${sFailedTrials}/${sAttempts}`);
  for (const [arm, list] of [['chariox', checks.charioxRuns], ['selkies', checks.selkiesRuns]]) {
    if (!Array.isArray(list)) continue;
    for (let i = 0; i < list.length; i++) {
      const r = list[i];
      if (r.exitCode !== 0 || (r.status && r.status !== 'OK')) {
        incompleteReasons.push(`${arm}_run${i + 1}_exit=${r.exitCode}(${r.status ?? 'unknown'})`);
      }
      if (arm === 'chariox' && checks.expectedCarrier && r.carrier && r.carrier !== checks.expectedCarrier) {
        incompleteReasons.push(`chariox_run${i + 1}_carrier=${r.carrier}!=${checks.expectedCarrier}`);
      }
      if (arm === 'chariox' && Array.isArray(r.cellCarrierSwitches) && r.cellCarrierSwitches.includes(spec.id)) {
        incompleteReasons.push(`chariox_run${i + 1}_cell_carrier_switch=${spec.id}`);
      }
    }
  }

  let p50Ratio = null;
  let p95Ratio = null;
  let pass = false;

  if (spec.lowerIsBetter) {
    if (cAgg.p50 !== null && sAgg.p50 !== null && sAgg.p50 > 0) p50Ratio = cAgg.p50 / sAgg.p50;
    if (cAgg.p95 !== null && sAgg.p95 !== null && sAgg.p95 > 0) p95Ratio = cAgg.p95 / sAgg.p95;
    pass = p50Ratio !== null && p95Ratio !== null && p50Ratio <= 0.9 && p95Ratio <= 0.9;
  } else {
    // Higher is better (FPS): pass if Chariox >= 1.1x Selkies, or display-saturated (>= 55 fps and >= Selkies).
    if (cAgg.p50 !== null && sAgg.p50 !== null && sAgg.p50 > 0) p50Ratio = cAgg.p50 / sAgg.p50;
    if (cAgg.p95 !== null && sAgg.p95 !== null && sAgg.p95 > 0) p95Ratio = cAgg.p95 / sAgg.p95;
    pass = p50Ratio !== null && (p50Ratio >= 1.1 || (cAgg.p50 >= 55 && cAgg.p50 >= sAgg.p50));
  }

  const complete = incompleteReasons.length === 0;
  return {
    ...spec,
    chariox: { ...cAgg, attempts: cAttempts, failed_trials: cFailedTrials, run_p50_spread: cRunP50s.length ? [Math.min(...cRunP50s), Math.max(...cRunP50s)] : null, run_p95_spread: cRunP95s.length ? [Math.min(...cRunP95s), Math.max(...cRunP95s)] : null },
    selkies: { ...sAgg, attempts: sAttempts, failed_trials: sFailedTrials, run_p50_spread: sRunP50s.length ? [Math.min(...sRunP50s), Math.max(...sRunP50s)] : null, run_p95_spread: sRunP95s.length ? [Math.min(...sRunP95s), Math.max(...sRunP95s)] : null },
    complete_pairs: completePairs,
    incomplete_reasons: incompleteReasons,
    p50_ratio: p50Ratio,
    p95_ratio: p95Ratio,
    status: !complete ? 'INCOMPLETE' : pass ? 'PASS' : 'FAIL',
  };
}

export function renderGapTable(rows, meta = {}) {
  const fmt = v => (v === null || v === undefined ? 'n/a' : Number(v).toFixed(1));
  const fmtRatio = v => (v === null || v === undefined ? 'n/a' : `${Number(v).toFixed(2)}x`);
  const fmtSpread = s => (s ? `[${fmt(s[0])}..${fmt(s[1])}]` : 'n/a');
  const lines = [
    `### Paired Benchmark Gap Table (${meta.label ?? 'baseline'})`,
    `- **Host**: ${meta.host ?? 'unknown'} | **DPR**: ${meta.dpr ?? 1} | **Encoder**: ${meta.encoder ?? 'software'} | **Path**: ${meta.path ?? 'hosted-relay'} | **Measured RTT**: ${fmt(meta.rtt_ms)} ms | **Runs**: ${meta.runs ?? 0}`,
    `- **OSS**: \`${meta.oss ?? 'unknown'}\` | **Cloud**: \`${meta.cloud ?? 'unknown'}\` | **fsync p99**: ${fmt(meta.fsync_p99_ms)} ms | **Idle Host CPU**: ${fmt(meta.idle_host_cpu_pct)}% | **Active Host CPU P95**: ${fmt(meta.host_cpu_p95)}%`,
    ...(meta.chariox_cpu_cores !== undefined ? [`- **Resources (mean/run)**: CPU \`source+pipeline\` Chariox **${fmt(meta.chariox_cpu_cores)}** cores vs Selkies **${fmt(meta.selkies_cpu_cores)}** cores | Wire down/up Chariox **${fmt(meta.chariox_down_mb)} / ${fmt(meta.chariox_up_mb)} MB** vs Selkies **${fmt(meta.selkies_down_mb)} / ${fmt(meta.selkies_up_mb)} MB**`] : []),
    '',
    '| Cell | Chariox P50 (spread) | Selkies P50 (spread) | P50 Ratio | Chariox P95 | Selkies P95 | P95 Ratio | N (C/S) | Verdict |',
    '|---|---:|---:|---:|---:|---:|---:|---:|:---:|',
  ];
  for (const r of rows) {
    const unit = r.metric === 'fps' ? ' fps' : ' ms';
    lines.push(
      `| **${r.id}** ${r.name} | ${fmt(r.chariox.p50)}${unit} ${fmtSpread(r.chariox.run_p50_spread)} | ${fmt(r.selkies.p50)}${unit} ${fmtSpread(r.selkies.run_p50_spread)} | ${fmtRatio(r.p50_ratio)} | ${fmt(r.chariox.p95)}${unit} | ${fmt(r.selkies.p95)}${unit} | ${fmtRatio(r.p95_ratio)} | ${r.chariox.count}/${r.selkies.count} | **${r.status}** |`,
    );
  }
  return lines.join('\n');
}

// Generate an ephemeral self-signed localhost TLS cert + SPKI hash for Chromium
// `--ignore-certificate-errors-spki-list=<spki>` so real TLS/WSS works cleanly
// through `startViewerNetwork` without disabling TLS checks globally.
export function generateLocalhostCert() {
  const dir = mkdtempSync(path.join(tmpdir(), 'cx-tls-'));
  try {
    const keyPath = path.join(dir, 'key.pem');
    const certPath = path.join(dir, 'cert.pem');
    execFileSync('openssl', [
      'req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1',
      '-nodes', '-days', '2',
      '-subj', '/CN=relay.chariox.test',
      '-addext', 'subjectAltName=IP:127.0.0.1,DNS:localhost,DNS:relay.chariox.test,DNS:selkies.chariox.test',
      '-keyout', keyPath, '-out', certPath,
    ], { stdio: 'ignore' });
    const pubDer = execFileSync('openssl', ['x509', '-in', certPath, '-pubkey', '-noout']);
    const spkiDer = execFileSync('openssl', ['pkey', '-pubin', '-outform', 'DER'], { input: pubDer });
    const spkiHash = execFileSync('openssl', ['dgst', '-sha256', '-binary'], { input: spkiDer }).toString('base64');
    return {
      key: readFileSync(keyPath, 'utf8'),
      cert: readFileSync(certPath, 'utf8'),
      spkiHash,
    };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

// Opaque TLS reverse proxy supporting both HTTPS and WSS upgrades to a local HTTP/WS backend.
export async function startTlsProxy({ targetHost = '127.0.0.1', targetPort, key, cert }) {
  const sockets = new Set();
  const server = tls.createServer({ key, cert }, client => {
    client.setNoDelay(true);
    const upstream = net.connect({ host: targetHost, port: targetPort });
    upstream.setNoDelay(true);
    sockets.add(client);
    sockets.add(upstream);
    client.pipe(upstream);
    upstream.pipe(client);
    const cleanup = () => {
      sockets.delete(client);
      sockets.delete(upstream);
      if (!client.destroyed) client.destroy();
      if (!upstream.destroyed) upstream.destroy();
    };
    client.on('error', cleanup);
    upstream.on('error', cleanup);
    client.on('close', cleanup);
    upstream.on('close', cleanup);
  });
  server.on('connection', raw => {
    sockets.add(raw);
    raw.once('close', () => sockets.delete(raw));
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const port = server.address().port;
  return {
    port,
    httpsOrigin: `https://127.0.0.1:${port}`,
    wssOrigin: `wss://127.0.0.1:${port}`,
    async close() {
      for (const s of sockets) try { s.destroy(); } catch {}
      sockets.clear();
      await Promise.race([
        new Promise(resolve => server.close(resolve)),
        new Promise(resolve => setTimeout(resolve, 1000)),
      ]);
    },
  };
}

// Deterministic local fixture server for C2b (animated canvas + text input) and C10b (60fps animation).
export async function startFixtureServer() {
  const html = `<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>Chariox Paired Animated Fixture</title>
<style>
  html, body { margin: 0; padding: 0; background: #ffffff; color: #111; font-family: system-ui, sans-serif; overflow: hidden; }
  #bar { display: flex; align-items: center; gap: 24px; height: 96px; box-sizing: border-box; padding: 20px 24px; background: #f4f6f8; border-bottom: 2px solid #d0d7de; }
  #animInput { width: 320px; height: 44px; font-size: 26px; padding: 4px 10px; border: 2px solid #222; background: #fff; color: #000; caret-color: transparent; }
  #hoverBtn { width: 220px; height: 48px; padding: 0 20px; font-size: 16px; border: 2px solid #111; background: #ffffff; color: #111; cursor: pointer; }
  #hoverBtn:hover { background: #111111; color: #ffffff; }
  #stage { display: block; width: 1280px; height: 600px; margin-top: 24px; background: #101820; }
</style>
</head>
<body>
  <div id="bar">
    <input id="animInput" type="text" autocomplete="off" spellcheck="false" />
    <button id="hoverBtn" type="button">Hover Target</button>
    <span id="counter">frame 0</span>
  </div>
  <canvas id="stage" width="1280" height="640"></canvas>
  <script>
    const canvas = document.getElementById('stage');
    const ctx = canvas.getContext('2d');
    const counter = document.getElementById('counter');
    const balls = Array.from({ length: 48 }, (_, i) => ({
      x: 40 + (i * 53) % 1200,
      y: 40 + (i * 37) % 560,
      vx: ((i % 7) + 2) * (i % 2 ? 1 : -1),
      vy: ((i % 5) + 2) * (i % 3 ? 1 : -1),
      r: 14 + (i % 10),
      color: 'hsl(' + ((i * 29) % 360) + ', 85%, 55%)',
    }));
    let frame = 0;
    function tick() {
      frame++;
      ctx.fillStyle = '#101820';
      ctx.fillRect(0, 0, canvas.width, canvas.height);
      // Alternating high-contrast corner block so physical frame counter sees every unique frame
      ctx.fillStyle = (frame % 2 === 0) ? '#ffffff' : '#000000';
      ctx.fillRect(0, 0, 128, 128);
      for (const b of balls) {
        b.x += b.vx; b.y += b.vy;
        if (b.x < b.r || b.x > canvas.width - b.r) b.vx *= -1;
        if (b.y < b.r || b.y > canvas.height - b.r) b.vy *= -1;
        ctx.fillStyle = b.color;
        ctx.beginPath();
        ctx.arc(b.x, b.y, b.r, 0, Math.PI * 2);
        ctx.fill();
      }
      if ((frame & 15) === 0) counter.textContent = 'frame ' + frame;
      requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);
  </script>
</body>
</html>`;
  const server = http.createServer((req, res) => {
    if (req.url === '/balls-input.html' || req.url === '/') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
      res.end(html);
      return;
    }
    res.writeHead(404);
    res.end('not found');
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const port = server.address().port;
  return {
    port,
    origin: `http://127.0.0.1:${port}`,
    url: `http://127.0.0.1:${port}/balls-input.html`,
    async close() {
      await new Promise(resolve => server.close(resolve));
    },
  };
}

/** Merge overrides onto a parent env, deleting any key explicitly set to undefined. */
export function buildChildEnv(parentEnv, overrides = {}) {
  const merged = { ...parentEnv };
  for (const [key, value] of Object.entries(overrides)) {
    if (value === undefined) delete merged[key];
    else merged[key] = value;
  }
  return merged;
}

/** Canonical per-kernel state directory where chariox-kernel resolves cloud-relay.json beside state.db. */
export function directKernelStateDir(kernelHome, daemonId) {
  return path.join(kernelHome, 'kernels', daemonId);
}

export function buildDirectKernelConfigToml(kernelStateDir) {
  // UserStateConfig::default() sets state.path = "~/.chariox/state/kernel.db", which resolves
  // private_runtime_state_root() to <kernelHome>/state/. Point state.path into the per-kernel
  // state directory so chariox-kernel loads <kernelStateDir>/cloud-relay.json cleanly.
  return `[state]\npath = ${JSON.stringify(path.join(kernelStateDir, 'state.db'))}\n`;
}

/** Prepare a clean per-arm kernel home so direct state config never leaks into subsequent relay runs. */
export async function prepareBenchmarkKernelHome(stateDir, { useScopedDirect = false, directDaemonId = null } = {}) {
  const kernelHome = path.join(stateDir, 'chariox-home');
  await rm(kernelHome, { recursive: true, force: true });
  await mkdir(kernelHome, { recursive: true, mode: 0o700 });
  if (!useScopedDirect) {
    return { kernelHome, kernelStateDir: null };
  }
  const kernelStateDir = directKernelStateDir(kernelHome, directDaemonId);
  await mkdir(kernelStateDir, { recursive: true, mode: 0o700 });
  await writeFile(path.join(kernelHome, 'config.toml'), buildDirectKernelConfigToml(kernelStateDir), { mode: 0o600 });
  return { kernelHome, kernelStateDir };
}

/** Build the child environment for the benchmark kernel, clearing inherited relay overrides on direct runs. */
export function buildBenchmarkKernelEnv(parentEnv, {
  preserveHome = false,
  stateDir,
  kernelHome,
  logsDir,
  kernelPort,
  mcpPort,
  codexPort,
  opencodePort,
  useScopedDirect = false,
  directDaemonId = null,
  relayPort,
  relayToken,
  runIndex,
  chromePath = '/usr/bin/google-chrome',
  gpu = false,
  openh264Path,
  kernelBrowserScript,
  ldLibraryPath,
}) {
  return buildChildEnv(parentEnv, {
    ...(preserveHome ? {} : { HOME: path.join(stateDir, 'home') }),
    CHARIOX_HOME: kernelHome,
    CHARIOX_LOG_DIR: logsDir,
    CHARIOX_KERNEL_HOST: '127.0.0.1',
    CHARIOX_KERNEL_PORT: String(kernelPort),
    CHARIOX_KERNEL_LOCAL_AUTH_TOKEN: undefined,
    CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE: undefined,
    CHARIOX_MCP_PORT: String(mcpPort),
    CHARIOX_CODEX_PORT: String(codexPort),
    CHARIOX_OPENCODE_PORT: String(opencodePort),
    ...(useScopedDirect ? {
      CHARIOX_DAEMON_ID: directDaemonId,
      CHARIOX_RELAY_URL: undefined,
      CHARIOX_RELAY_TOKEN: undefined,
    } : {
      CHARIOX_RELAY_URL: `ws://127.0.0.1:${relayPort}`,
      CHARIOX_RELAY_TOKEN: relayToken,
    }),
    CHARIOX_DAEMON_ALIAS: `bench-r${runIndex}`,
    CHARIOX_KERNEL_BROWSER_EXECUTABLE: chromePath,
    CHARIOX_KERNEL_BROWSER_HEADLESS: '0',
    CHARIOX_KERNEL_BROWSER_DISPLAY: '1',
    CHARIOX_KERNEL_BROWSER_MIRROR: '1',
    CHARIOX_BROWSER_DISPLAY_SOFTWARE: gpu ? '0' : '1',
    ...(openh264Path !== undefined ? { CHARIOX_BROWSER_DISPLAY_OPENH264: openh264Path } : {}),
    ...(kernelBrowserScript ? { CHARIOX_KERNEL_BROWSER_SCRIPT: kernelBrowserScript } : {}),
    LD_LIBRARY_PATH: ldLibraryPath ?? parentEnv.LD_LIBRARY_PATH ?? '',
  });
}

function encodeWsTextFrame(text) {
  const payload = Buffer.from(text, 'utf8');
  const mask = randomBytes(4);
  let header;
  if (payload.length < 126) {
    header = Buffer.from([0x81, 0x80 | payload.length]);
  } else if (payload.length < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x81;
    header[1] = 0x80 | 126;
    header.writeUInt16BE(payload.length, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x81;
    header[1] = 0x80 | 127;
    header.writeBigUInt64BE(BigInt(payload.length), 2);
  }
  const masked = Buffer.alloc(payload.length);
  for (let i = 0; i < payload.length; i++) masked[i] = payload[i] ^ mask[i & 3];
  return Buffer.concat([header, mask, masked]);
}

function decodeWsFrames(buf) {
  const messages = [];
  let offset = 0;
  while (offset + 2 <= buf.length) {
    const opcode = buf[offset] & 0x0f;
    const masked = (buf[offset + 1] & 0x80) !== 0;
    let len = buf[offset + 1] & 0x7f;
    let pos = offset + 2;
    if (len === 126) {
      if (pos + 2 > buf.length) break;
      len = buf.readUInt16BE(pos);
      pos += 2;
    } else if (len === 127) {
      if (pos + 8 > buf.length) break;
      len = Number(buf.readBigUInt64BE(pos));
      pos += 8;
    }
    const maskBytes = masked ? 4 : 0;
    if (pos + maskBytes + len > buf.length) break;
    let payload = buf.subarray(pos + maskBytes, pos + maskBytes + len);
    if (masked) {
      const mask = buf.subarray(pos, pos + 4);
      const out = Buffer.alloc(len);
      for (let i = 0; i < len; i++) out[i] = payload[i] ^ mask[i & 3];
      payload = out;
    }
    if (opcode === 0x1) messages.push(payload.toString('utf8'));
    offset = pos + maskBytes + len;
  }
  return { messages, rest: buf.subarray(offset) };
}

/** Query the live kernel's authoritative RelayStatus and CloudRelayStatus over local IPC (independent of log level). */
export async function queryLocalKernelRelayState({ kernelPort, kernelHome, timeoutMs = 2000 }) {
  const tokenPath = path.join(kernelHome, 'state', 'kernel-local-auth', `${kernelPort}.token`);
  const token = readFileSync(tokenPath, 'utf8').trim();
  if (!token) throw new Error(`empty kernel local auth token at ${tokenPath}`);
  return new Promise((resolve, reject) => {
    const req = http.request({
      host: '127.0.0.1',
      port: kernelPort,
      path: '/kernel',
      headers: {
        Connection: 'Upgrade',
        Upgrade: 'websocket',
        'Sec-WebSocket-Version': '13',
        'Sec-WebSocket-Key': randomBytes(16).toString('base64'),
        Authorization: `Bearer ${token}`,
      },
    });
    const timer = setTimeout(() => {
      req.destroy();
      reject(new Error('local kernel RelayStatus query timed out'));
    }, timeoutMs);
    let socket = null;
    const done = (err, value) => {
      clearTimeout(timer);
      try { socket?.destroy(); } catch {}
      if (err) reject(err);
      else resolve(value);
    };
    req.on('error', err => done(err));
    req.on('response', res => done(new Error(`unexpected HTTP ${res.statusCode} on /kernel`)));
    req.on('upgrade', (_res, sock, head) => {
      socket = sock;
      const relayReqId = randomUUID();
      const cloudReqId = randomUUID();
      let relayStatus = null;
      let cloudProfile = undefined;
      let pendingBuf = head?.length ? Buffer.from(head) : Buffer.alloc(0);
      const onChunk = chunk => {
        pendingBuf = Buffer.concat([pendingBuf, chunk]);
        const { messages, rest } = decodeWsFrames(pendingBuf);
        pendingBuf = rest;
        for (const msg of messages) {
          let frame;
          try { frame = JSON.parse(msg); } catch { continue; }
          if (frame.request_id === relayReqId) {
            if (frame.error) return done(new Error(frame.error.message ?? 'RelayStatus failed'));
            relayStatus = frame.response?.RelayStatus?.status ?? frame.RelayStatus?.status ?? null;
          } else if (frame.request_id === cloudReqId) {
            if (frame.error) return done(new Error(frame.error.message ?? 'CloudRelayStatus failed'));
            cloudProfile = frame.response?.CloudRelayStatus?.profile ?? frame.CloudRelayStatus?.profile ?? null;
          }
          if (relayStatus !== null && cloudProfile !== undefined) {
            return done(null, { relayStatus, cloudProfile });
          }
        }
      };
      sock.on('data', onChunk);
      sock.on('error', err => done(err));
      sock.on('close', () => {
        if (relayStatus === null || cloudProfile === undefined) done(new Error('kernel socket closed before status replies'));
      });
      if (pendingBuf.length) onChunk(Buffer.alloc(0));
      sock.write(encodeWsTextFrame(JSON.stringify({ type: 'request', request_id: relayReqId, command_id: relayReqId, request: { RelayStatus: null } })));
      sock.write(encodeWsTextFrame(JSON.stringify({ type: 'request', request_id: cloudReqId, command_id: cloudReqId, request: { CloudRelayStatus: null } })));
    });
    req.end();
  });
}

/** Wait for the spawned direct-arm kernel to report live scoped relay registration and matching Cloud profile. */
export async function waitForDirectKernelRelayRegistration({
  kernelPort,
  kernelHome,
  expectedDaemonId,
  expectedRelayUrl,
  timeoutMs = 15000,
  pollIntervalMs = 150,
  queryState = queryLocalKernelRelayState,
}) {
  const deadline = Date.now() + timeoutMs;
  let lastReason = 'kernel local auth / status not yet ready';
  while (Date.now() < deadline) {
    try {
      const { relayStatus, cloudProfile } = await queryState({ kernelPort, kernelHome, timeoutMs: Math.min(2000, Math.max(250, deadline - Date.now())) });
      if (relayStatus?.registration_refused) {
        throw new Error(`direct-arm kernel relay registration refused: ${relayStatus.registration_refused.reason ?? 'unknown'}`);
      }
      const daemonMatch = relayStatus?.daemon_id === expectedDaemonId;
      const relayMatch = !expectedRelayUrl || relayStatus?.relay_url === expectedRelayUrl;
      const profileMatch = cloudProfile?.kernel_id === expectedDaemonId;
      if (relayStatus?.connected === true && daemonMatch && relayMatch && profileMatch) {
        return { relayStatus, cloudProfile };
      }
      lastReason = `connected=${relayStatus?.connected} daemon_id=${relayStatus?.daemon_id} relay_url=${relayStatus?.relay_url} profile_kernel_id=${cloudProfile?.kernel_id ?? null}`;
    } catch (error) {
      if (/registration refused/i.test(error?.message ?? '')) throw error;
      lastReason = error?.message ?? String(error);
    }
    await new Promise(resolve => setTimeout(resolve, pollIntervalMs));
  }
  throw new Error(`direct-arm chariox-kernel did not complete scoped relay registration within ${timeoutMs}ms (${lastReason})`);
}
