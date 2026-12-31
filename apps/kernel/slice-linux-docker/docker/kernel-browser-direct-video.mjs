// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1218: zero-copy direct VideoFrame(video|canvas) + WebCodecs H.264 capture inside the private Mirror2 isolated world.
// Eliminates full-page Page.startScreencast JPEG encode, 15 MB/s CDP round-trip through Node, main-thread atob() loops,
// full-page JPEG decode and crop copies for unprotected <video>/<canvas> regions while preserving all MP-11 fences.
import { randomUUID } from 'node:crypto';
import { lowDelayBaselineKey } from './kernel-browser-h264.mjs';
import { regionProtectionChanged } from './kernel-browser-region-protection.mjs';

const MAX_CHUNK_BASE64 = 4 * 1024 * 1024;

function installDirectVideoController(world, args) {
  const { ctlKey, bindingName, regionId, width, height, bitrate, codec, preferSoftware, generation } = args;
  let unwind = () => {};
  try {
    if (typeof VideoEncoder === 'undefined' || typeof VideoFrame === 'undefined') return { ok: false, reason: 'no_webcodecs' };
    if (!world || typeof world.mediaNode !== 'function') return { ok: false, reason: 'no_world' };
    const el = world.mediaNode(regionId);
    if (!el || !el.isConnected) return { ok: false, reason: 'no_element' };
    const tag = el.localName;
    if (tag !== 'video') return { ok: false, reason: 'unsupported_tag' };
    const cw = width - (width % 2), ch = height - (height % 2);
    const isClipped = Boolean(args.clipped);
    const cropX = isClipped && Number.isFinite(args.cropX) && args.cropX > 0 ? args.cropX : 0;
    const cropY = isClipped && Number.isFinite(args.cropY) && args.cropY > 0 ? args.cropY : 0;
    if (cw < 2 || ch < 2 || cw > 2560 || ch > 2560 || cw * ch > 2560 * 1600) return { ok: false, reason: 'bounds' };
    if (isClipped && (cw < 16 || ch < 16)) return { ok: false, reason: 'bounds' };
    if (el.mediaKeys) return { ok: false, reason: 'eme_drm' };
    const hasNativeOverlay = () => {
      if (el.controls || (typeof el.hasAttribute === 'function' && el.hasAttribute('controls'))) return true;
      const tracks = el.textTracks;
      if (tracks && typeof tracks.length === 'number') {
        for (let i = 0; i < tracks.length; i++) {
          if (tracks[i]?.mode === 'showing') return true;
        }
      }
      return false;
    };
    if (hasNativeOverlay()) return { ok: false, reason: 'native_overlay' };
    const hasBoxInset = () => {
      const st = getComputedStyle(el);
      if (!st) return false;
      for (const prop of ['paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft', 'borderTopWidth', 'borderRightWidth', 'borderBottomWidth', 'borderLeftWidth']) {
        if ((parseFloat(st[prop]) || 0) > 0) return true;
      }
      return false;
    };
    if (hasBoxInset()) return { ok: false, reason: 'box_inset' };
    if (el.readyState < 2 || el.videoWidth < 2 || el.videoHeight < 2) return { ok: false, reason: 'video_not_ready' };
    const getFit = () => (getComputedStyle(el).objectFit || 'contain').trim();
    const parsePosAxis = (tok, axis) => {
      if (!tok || tok === 'center') return { pct: 0.5, px: 0, ok: true };
      if (axis === 'x' && tok === 'left') return { pct: 0, px: 0, ok: true };
      if (axis === 'x' && tok === 'right') return { pct: 1, px: 0, ok: true };
      if (axis === 'y' && tok === 'top') return { pct: 0, px: 0, ok: true };
      if (axis === 'y' && tok === 'bottom') return { pct: 1, px: 0, ok: true };
      const pct = /^(-?\d+(?:\.\d+)?)%$/.exec(tok);
      if (pct) return { pct: Number(pct[1]) / 100, px: 0, ok: true };
      const px = /^(-?\d+(?:\.\d+)?)px$/.exec(tok);
      if (px) return { pct: 0, px: Number(px[1]), ok: true };
      const calc = /^calc\(\s*(-?\d+(?:\.\d+)?)%\s*([+-])\s*(-?\d+(?:\.\d+)?)px\s*\)$/.exec(tok);
      if (calc) return { pct: Number(calc[1]) / 100, px: (calc[2] === '-' ? -1 : 1) * Number(calc[3]), ok: true };
      return { pct: 0.5, px: 0, ok: false };
    };
    const getPosition = () => {
      const raw = (getComputedStyle(el).objectPosition || '50% 50%').trim();
      const tokens = raw.match(/calc\([^)]*\)|\S+/g) || [];
      if (tokens.length === 0) return { xPct: 0.5, xPx: 0, yPct: 0.5, yPx: 0, ok: true };
      if (tokens.length > 2) return { xPct: 0.5, xPx: 0, yPct: 0.5, yPx: 0, ok: false };
      const x = parsePosAxis(tokens[0], 'x');
      const y = parsePosAxis(tokens[1] ?? '50%', 'y');
      return { xPct: x.pct, xPx: x.px, yPct: y.pct, yPx: y.px, ok: x.ok && y.ok };
    };
    const needsFitCanvas = () => {
      if (el.videoWidth < 2 || el.videoHeight < 2) return false;
      if (isClipped) return true;
      const pos = getPosition();
      if (!pos.ok || pos.xPx !== 0 || pos.yPx !== 0) return true;
      const fit = getFit();
      if (fit === 'fill') return false;
      const srcRatio = el.videoWidth / el.videoHeight, dstRatio = cw / ch;
      const ratioDiff = Math.abs(srcRatio / dstRatio - 1);
      const nonCentered = pos.xPct !== 0.5 || pos.yPct !== 0.5;
      if (ratioDiff > (nonCentered ? 0.001 : 0.02)) return true;
      if (fit === 'none' && (el.videoWidth !== cw || el.videoHeight !== ch)) return true;
      if (fit === 'scale-down' && (el.videoWidth < cw || el.videoHeight < ch)) return true;
      return false;
    };
    const canCaptureAspect = () => getPosition().ok && (!needsFitCanvas() || typeof OffscreenCanvas !== 'undefined');
    if (!canCaptureAspect()) return { ok: false, reason: 'aspect_mismatch' };
    let fitCanvas = null, fitCtx = null;
    const isTransparentBg = bg => !bg || bg === 'transparent'
      || /^rgba\(\s*[^,]+,\s*[^,]+,\s*[^,]+,\s*(?:0+(?:\.0*)?|\.0+)\s*\)$/i.test(bg)
      || /\/\s*(?:0+(?:\.0*)?|\.0+)%?\s*\)$/.test(bg);
    const effectiveBg = () => {
      for (let at = el, d = 0; at && d < 64; d++) {
        const readStyle = at.ownerDocument?.defaultView?.getComputedStyle ?? getComputedStyle;
        const bg = readStyle(at)?.backgroundColor;
        if (!isTransparentBg(bg)) return bg;
        const root = typeof at.getRootNode === 'function' ? at.getRootNode() : null;
        at = at.assignedSlot ?? at.parentElement ?? (root && root.nodeType === 11 ? root.host ?? null : null);
      }
      return '#000';
    };
    const captureFrame = (timestamp) => {
      if (!needsFitCanvas()) return new VideoFrame(el, { timestamp });
      const pos = getPosition();
      if (!pos.ok) throw Error('unsupported_object_position');
      if (!fitCanvas) {
        fitCanvas = new OffscreenCanvas(cw, ch);
        fitCtx = fitCanvas.getContext('2d', { alpha: false });
      }
      if (!fitCtx) throw Error('fit_canvas_unavailable');
      const sw = el.videoWidth, sh = el.videoHeight, fit = getFit();
      const rect = typeof el.getBoundingClientRect === 'function' ? el.getBoundingClientRect() : null;
      const elemW = isClipped
        ? (rect && rect.width > 0 ? rect.width : (Number.isFinite(args.elementWidth) && args.elementWidth > 0 ? args.elementWidth : cw))
        : cw;
      const elemH = isClipped
        ? (rect && rect.height > 0 ? rect.height : (Number.isFinite(args.elementHeight) && args.elementHeight > 0 ? args.elementHeight : ch))
        : ch;
      const sx = isClipped ? 1 : (rect && rect.width > 0 ? cw / rect.width : 1);
      const sy = isClipped ? 1 : (rect && rect.height > 0 ? ch / rect.height : 1);
      let dw = elemW, dh = elemH;
      if (fit === 'cover') { const k = Math.max(elemW / sw, elemH / sh); dw = sw * k; dh = sh * k; }
      else if (fit === 'none') { dw = sw * sx; dh = sh * sy; }
      else if (fit === 'scale-down') {
        const k = Math.min(elemW / sw, elemH / sh);
        const nw = sw * sx, nh = sh * sy;
        if (nw <= elemW && nh <= elemH) { dw = nw; dh = nh; } else { dw = sw * k; dh = sh * k; }
      }
      else if (fit !== 'fill') { const k = Math.min(elemW / sw, elemH / sh); dw = sw * k; dh = sh * k; }
      const dx = (elemW - dw) * pos.xPct + pos.xPx * sx - cropX;
      const dy = (elemH - dh) * pos.yPct + pos.yPx * sy - cropY;
      fitCtx.fillStyle = effectiveBg();
      fitCtx.fillRect(0, 0, cw, ch);
      fitCtx.drawImage(el, dx, dy, dw, dh);
      return new VideoFrame(fitCanvas, { timestamp });
    };
    // Synchronously prove the element is not cross-origin tainted before switching off screencast.
    try {
      const probe = new VideoFrame(el, { timestamp: 1 });
      probe.close();
    } catch {
      return { ok: false, reason: 'tainted_or_unreadable' };
    }

    const base64 = bytes => {
      let text = '';
      for (let i = 0; i < bytes.length; i += 8192) text += String.fromCharCode(...bytes.subarray(i, i + 8192));
      return btoa(text);
    };
    const makeConfig = (bps, useSw) => ({
      codec,
      width: cw,
      height: ch,
      framerate: 60,
      bitrate: Math.max(200_000, Math.floor(bps * 0.45)),
      bitrateMode: 'variable',
      // Realtime mode synchronously initializes Apple's rate controller,
      // blocking the GPU process for about five seconds on a cold launch.
      latencyMode: args.mac && !useSw ? 'quality' : 'realtime',
      hardwareAcceleration: useSw ? 'prefer-software' : 'prefer-hardware',
      ...(codec.startsWith('avc') ? { avc: { format: 'annexb' } } : {}),
    });

    const emit = globalThis[bindingName];
    if (typeof emit !== 'function') return { ok: false, reason: 'no_binding' };

    let closed = false, paused = false, forceKey = true, curBitrate = bitrate;
    let useSoftware = Boolean(preferSoftware), hardwareFallback = false;
    let encoder = null, lastTimestamp = 0, rvfcHandle = null, rafHandle = null;
    const presented = () => {
      const q = el.getVideoPlaybackQuality();
      return Number.isFinite(q?.totalVideoFrames) && Number.isFinite(q.droppedVideoFrames)
        ? q.totalVideoFrames - q.droppedVideoFrames : null;
    };
    const samplePlayback = typeof el.getVideoPlaybackQuality === 'function' && presented() !== null;
    let sampleTimer = null, lastPresented = -1;
    let hwWatchdog = null, gotChunkForCurrentEncoder = false, lastEncodedAt = 0;
    const clearWatchdog = () => { if (hwWatchdog !== null) { clearTimeout(hwWatchdog); hwWatchdog = null; } };
    const closeEncoder = () => { clearWatchdog(); try { encoder?.close(); } catch {} encoder = null; };
    const detachObservers = () => {
      controlsObserver?.disconnect();
      controlsObserver = null;
      if (typeof el.textTracks?.removeEventListener === 'function') {
        el.textTracks.removeEventListener('change', onOverlayCheck);
        el.textTracks.removeEventListener('addtrack', onOverlayCheck);
      }
      el.removeEventListener('playing', onMediaWake);
      el.removeEventListener('seeked', onImmediateMediaWake);
      el.removeEventListener('loadeddata', onImmediateMediaWake);
      el.removeEventListener('canplay', onMediaWake);
      el.removeEventListener('resize', onVideoResize);
    };
    const fail = reason => {
      if (closed) return;
      closed = true;
      stopLoops();
      detachObservers();
      closeEncoder();
      delete globalThis[ctlKey];
      try { emit(`ERR|${generation}|${reason}`); } catch {}
    };
    const stopLoops = () => {
      clearWatchdog();
      if (sampleTimer !== null) { clearTimeout(sampleTimer); sampleTimer = null; }
      if (rvfcHandle !== null && typeof el.cancelVideoFrameCallback === 'function') {
        try { el.cancelVideoFrameCallback(rvfcHandle); } catch {}
      }
      rvfcHandle = null;
      if (rafHandle !== null) { try { cancelAnimationFrame(rafHandle); } catch {} rafHandle = null; }
    };

    const switchToSoftware = () => {
      if (closed || useSoftware) { fail('encode_failed'); return; }
      useSoftware = true;
      hardwareFallback = true;
      forceKey = true;
      closeEncoder();
      if (!openEncoder()) { fail('sw_configure_failed'); return; }
      encodeCurrent(true);
    };

    const openEncoder = () => {
      closeEncoder();
      gotChunkForCurrentEncoder = false;
      const cfg = makeConfig(curBitrate, useSoftware);
      try {
        const enc = new VideoEncoder({
          output(chunk) {
            if (closed || encoder !== enc) return;
            gotChunkForCurrentEncoder = true;
            clearWatchdog();
            if (chunk.byteLength > 3 * 1024 * 1024) { forceKey = true; return; }
            const buf = new Uint8Array(chunk.byteLength);
            chunk.copyTo(buf);
            const acc = useSoftware ? (hardwareFallback ? 'swfb' : 'sw') : 'hw';
            const kind = chunk.type === 'key' ? 'K' : 'D';
            try { emit(`${generation}|${kind}|${acc}|${Date.now()}|${base64(buf)}`); } catch {}
          },
          error() {
            if (closed || encoder !== enc) return;
            if (!useSoftware) switchToSoftware();
            else fail('encode_error');
          },
        });
        encoder = enc;
        enc.configure(cfg);
        return true;
      } catch {
        closeEncoder();
        return false;
      }
    };

    const encodeCurrent = (immediateKey = false) => {
      if (closed || paused) return;
      if (!el.isConnected || el.mediaKeys) { fail('element_retired'); return; }
      if (hasNativeOverlay()) { fail('native_overlay'); return; }
      if (hasBoxInset()) { fail('box_inset'); return; }
      if (el.readyState < 2 || el.videoWidth < 2 || el.videoHeight < 2) return;
      if (!encoder || encoder.state !== 'configured') {
        if (!openEncoder()) { if (!useSoftware) switchToSoftware(); else fail('open_failed'); return; }
      }
      if (encoder.encodeQueueSize >= 4) return;
      const needKey = Boolean(forceKey || immediateKey);
      let vf = null;
      try {
        lastTimestamp = Math.max(lastTimestamp + 1, Math.round(performance.now() * 1000));
        if (samplePlayback) lastPresented = presented();
        vf = captureFrame(lastTimestamp);
        encoder.encode(vf, { keyFrame: needKey });
        forceKey = false;
        lastEncodedAt = performance.now();
        if (!useSoftware && !gotChunkForCurrentEncoder && hwWatchdog === null) {
          // A cold VideoToolbox session takes about five seconds. Encoder errors still fail immediately.
          hwWatchdog = setTimeout(() => {
            hwWatchdog = null;
            if (!closed && !paused && !gotChunkForCurrentEncoder && !useSoftware) switchToSoftware();
          }, args.mac ? 8000 : 4000);
        }
      } catch {
        if (!useSoftware) switchToSoftware();
        else fail('frame_capture_failed');
      } finally {
        try { vf?.close(); } catch {}
      }
    };

    const arm = () => {
      if (closed || paused) return;
      // Chrome coalesces video callbacks even when the decoder presents 60 distinct
      // frames/s (macOS and Linux). Read the counter between compositor ticks.
      if (samplePlayback) {
        if (sampleTimer !== null) return;
        const sample = () => {
          sampleTimer = null;
          if (closed || paused || el.paused || el.ended) return;
          if (presented() !== lastPresented) encodeCurrent(false);
          if (!closed && !paused) sampleTimer = setTimeout(sample, 5);
        };
        sample();
      } else if (typeof el.requestVideoFrameCallback === 'function') {
        if (rvfcHandle === null) {
          const onVideoFrame = () => {
            rvfcHandle = null;
            if (closed || paused) return;
            // Re-arm BEFORE encoding so encode/capture time never slips past the next vsync boundary.
            rvfcHandle = el.requestVideoFrameCallback(onVideoFrame);
            encodeCurrent(false);
          };
          rvfcHandle = el.requestVideoFrameCallback(onVideoFrame);
        }
      } else if (rafHandle === null) {
        const onRaf = () => {
          rafHandle = null;
          if (closed || paused) return;
          rafHandle = requestAnimationFrame(onRaf);
          encodeCurrent(false);
        };
        rafHandle = requestAnimationFrame(onRaf);
      }
    };

    const onMediaWake = () => {
      if (closed || paused) return;
      if (performance.now() - lastEncodedAt > 100) encodeCurrent(false);
      arm();
    };
    const onImmediateMediaWake = () => {
      if (closed || paused) return;
      encodeCurrent(false);
      arm();
    };
    const onVideoResize = () => {
      if (closed) return;
      if (!canCaptureAspect()) { fail('aspect_changed'); return; }
      if (!paused) { forceKey = true; encodeCurrent(true); arm(); }
    };
    const onOverlayCheck = () => {
      if (!closed && hasNativeOverlay()) fail('native_overlay');
    };
    let controlsObserver = null;
    const ctl = {
      requestKey() {
        if (closed) return;
        forceKey = true;
        if (!paused && performance.now() - lastEncodedAt > 25) encodeCurrent(true);
      },
      setBitrate(nextBitrate) {
        if (closed || !Number.isFinite(nextBitrate) || nextBitrate <= 0) return;
        curBitrate = nextBitrate;
        if (encoder && encoder.state === 'configured') {
          try {
            encoder.configure(makeConfig(curBitrate, useSoftware));
            forceKey = true;
          } catch {
            if (!useSoftware) switchToSoftware();
            else { closeEncoder(); forceKey = true; }
          }
        }
      },
      setPaused(nextPaused) {
        if (closed) return;
        paused = Boolean(nextPaused);
        if (paused) stopLoops();
        else { forceKey = true; encodeCurrent(true); arm(); }
      },
      stop() {
        if (closed) return;
        closed = true;
        stopLoops();
        detachObservers();
        closeEncoder();
        delete globalThis[ctlKey];
      },
    };
    unwind = () => { try { ctl.stop(); } catch {} };

    if (typeof MutationObserver === 'function') {
      try {
        controlsObserver = new MutationObserver(onOverlayCheck);
        controlsObserver.observe(el, { attributes: true, attributeFilter: ['controls'] });
      } catch {
        controlsObserver = null;
      }
    }
    if (typeof el.textTracks?.addEventListener === 'function') {
      el.textTracks.addEventListener('change', onOverlayCheck);
      el.textTracks.addEventListener('addtrack', onOverlayCheck);
    }
    el.addEventListener('playing', onMediaWake);
    el.addEventListener('seeked', onImmediateMediaWake);
    el.addEventListener('loadeddata', onImmediateMediaWake);
    el.addEventListener('canplay', onMediaWake);
    el.addEventListener('resize', onVideoResize);

    if (!openEncoder()) {
      if (!useSoftware) {
        useSoftware = true;
        hardwareFallback = true;
        if (!openEncoder()) { unwind(); return { ok: false, reason: 'configure_failed' }; }
      } else {
        unwind();
        return { ok: false, reason: 'configure_failed' };
      }
    }

    globalThis[ctlKey] = ctl;
    // Emit an immediate initial keyframe so the viewer paints immediately even if paused.
    encodeCurrent(true);
    if (closed) { unwind(); return { ok: false, reason: 'encode_failed' }; }
    arm();
    if (closed) { unwind(); return { ok: false, reason: 'arm_failed' }; }
    return { ok: true, tag, acceleration: useSoftware ? 'prefer-software' : 'prefer-hardware' };
  } catch (e) {
    unwind();
    return { ok: false, reason: String(e?.name || 'error') };
  }
}

export class DirectVideoCapture {
  constructor({
    connection, sessionId, executionContextId, uniqueContextId = null, worldRef, tab, regionId,
    width, height, bitrate, codec = 'avc1.420033', policy, allowed,
    clipped = false, cropX = 0, cropY = 0, elementWidth = null, elementHeight = null,
    platform = process.platform, preferSoftware = false, exactCapture = null, timing = () => {}, now = () => Date.now(),
    onRegister = null, onUnregister = null,
  }) {
    const token = randomUUID().replace(/-/g, '').slice(0, 12);
    Object.assign(this, {
      connection, sessionId, executionContextId, uniqueContextId, worldRef, tab, regionId,
      width, height, bitrate, codec, policy, allowed,
      clipped: Boolean(clipped), cropX, cropY, elementWidth, elementHeight,
      mac: platform === 'darwin',
      preferSoftware: Boolean(preferSoftware), exactCapture, timing, now,
      onRegister, onUnregister,
      bindingName: `__cxDv_${token}`,
      ctlKey: `__cxDvCtl_${token}`,
    });
    this.region = { css_width: width, css_height: height };
    this.preencoded = true;
    this.listeners = new Set();
    this.latest = null;
    this.serial = 0;
    this.generation = 0;
    this.fenceAt = 0;
    this.fenced = false;
    this.closed = false;
    this.regionRevision = 0;
    this.changedAt = 0;
    this.awaitingKey = true;
    this.lastKeyReqAt = -Infinity;
    this.hardwareFallback = false;
    this.acceleration = null;
    this.started = false;
    this.installed = false;
    this.installPending = false;
    this.off = null;
  }

  subscribe(fn) {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  onFence(fn) {
    if (this.closed || this.fenced) { fn(); return () => {}; }
    (this.fenceListeners ??= new Set()).add(fn);
    return () => this.fenceListeners.delete(fn);
  }

  sample(after = -1) {
    return this.valid() && this.latest && this.latest.serial > after && this.admits(this.latest) ? this.latest : null;
  }

  valid() {
    return !this.closed && !this.fenced && this.allowed(this.policy);
  }

  admits(frame) {
    return Boolean(frame) && this.valid() && frame.generation === this.generation && frame.capturedAt >= this.fenceAt && frame.document_id === this.tab.document_id;
  }

  // Synchronous MP-11 fence: called by host.replaceProtection() BEFORE a Vault fill target takes effect,
  // and on navigation / protection / context destruction events.
  fence(reason, permanent = false) {
    this.generation++;
    this.regionRevision++;
    this.fenceAt = this.now();
    this.latest = null;
    this.awaitingKey = true;
    if (permanent) {
      this.fenced = true;
      for (const fn of [...this.fenceListeners ?? []]) fn();
      this.fenceListeners?.clear();
    }
    this.timing(`direct_video_fenced ${reason}`, performance.timeOrigin + performance.now());
    if (permanent && (this.started || this.installed || this.installPending)) void this.stopInPage();
  }

  rejected(reason, replacement) {
    if (reason === 'serial_skipped' && !this.closed && !this.fenced) {
      // A replacement key already starts a fresh chain. Asking again here
      // would discard the next delta and send a second large key on recovery.
      if (this.mac && replacement?.crop?.key && replacement.crop.acceleration === 'prefer-hardware') return;
      this.requestKey();
    }
  }

  contextParam() {
    return this.uniqueContextId ? { uniqueContextId: this.uniqueContextId } : { contextId: this.executionContextId };
  }

  onMessage(message) {
    if (message.sessionId !== this.sessionId || this.closed) return;
    if (message.method === 'Page.frameNavigated' && !message.params?.frame?.parentId) { this.fence('navigation', true); return; }
    if (message.method === 'Runtime.executionContextsCleared') { this.fence('context', true); return; }
    if (message.method === 'Runtime.executionContextDestroyed' && (
      (this.uniqueContextId && message.params?.executionContextUniqueId === this.uniqueContextId) ||
      message.params?.executionContextId === this.executionContextId
    )) { this.fence('context', true); return; }
    if (regionProtectionChanged(message, this.sessionId, { targets: false })) { this.fence('protection', true); return; }
    if (message.method !== 'Runtime.bindingCalled' || message.params?.name !== this.bindingName) return;
    if (message.params?.executionContextId !== undefined && message.params.executionContextId !== this.executionContextId) return;
    const payload = message.params?.payload;
    if (typeof payload !== 'string' || payload.length > MAX_CHUNK_BASE64 + 128) return;
    if (payload.startsWith('ERR|')) { this.fence('runtime_error', true); return; }
    const p1 = payload.indexOf('|'); if (p1 < 1) return;
    const p2 = payload.indexOf('|', p1 + 1); if (p2 < 0) return;
    const p3 = payload.indexOf('|', p2 + 1); if (p3 < 0) return;
    const p4 = payload.indexOf('|', p3 + 1); if (p4 < 0) return;
    const gen = Number(payload.slice(0, p1));
    const kind = payload.slice(p1 + 1, p2);
    const acc = payload.slice(p2 + 1, p3);
    const capturedAt = Number(payload.slice(p3 + 1, p4));
    const data_base64 = payload.slice(p4 + 1);
    if (!Number.isSafeInteger(gen) || (kind !== 'K' && kind !== 'D') || !Number.isFinite(capturedAt) || !data_base64 || data_base64.length > MAX_CHUNK_BASE64) return;
    const key = kind === 'K';
    if (this.awaitingKey && !key) return;
    const acceleration = acc === 'hw' ? 'prefer-hardware' : 'prefer-software';
    if (acc === 'swfb') this.hardwareFallback = true;
    if (this.acceleration !== acceleration) {
      this.acceleration = acceleration;
      this.timing(`direct_video_${acceleration === 'prefer-hardware' ? 'hw' : 'sw'}`, performance.timeOrigin + performance.now());
    }
    const frame = {
      data_base64: this.mac && key && acc === 'hw' ? lowDelayBaselineKey(data_base64) : data_base64,
      width: this.width,
      height: this.height,
      capturedAt,
      captured_ms: capturedAt,
      generation: gen,
      document_id: this.tab.document_id,
      tab_id: this.tab.tab_id,
      motion: true,
      crop: { preencoded: true, key, acceleration },
    };
    if (!this.admits(frame)) return;
    if (key) { this.awaitingKey = false; this.lastKeyReqAt = -Infinity; }
    frame.serial = ++this.serial;
    frame.signature = `${this.generation}:${frame.serial}`;
    this.latest = frame;
    this.changedAt = performance.now();
    for (const listener of this.listeners) if (this.admits(frame)) listener(frame);
  }

  async start() {
    if (!this.valid()) return false;
    this.onRegister?.(this);
    this.off = this.connection.subscribe(message => this.onMessage(message));
    try {
      await this.connection.send('Runtime.addBinding', { name: this.bindingName, executionContextId: this.executionContextId }, this.sessionId);
      if (this.closed || !this.valid()) {
        await this.cleanup();
        return false;
      }
      const args = {
        ctlKey: this.ctlKey,
        bindingName: this.bindingName,
        regionId: this.regionId,
        width: this.width,
        height: this.height,
        bitrate: this.bitrate,
        codec: this.codec,
        clipped: this.clipped,
        cropX: this.cropX,
        cropY: this.cropY,
        elementWidth: this.elementWidth,
        elementHeight: this.elementHeight,
        mac: this.mac,
        preferSoftware: this.preferSoftware,
        generation: this.generation,
      };
      const expr = `(${installDirectVideoController.toString()})(${this.worldRef},${JSON.stringify(args)})`;
      this.installPending = true;
      const reply = await this.connection.send('Runtime.evaluate', { expression: expr, ...this.contextParam(), returnByValue: true }, this.sessionId);
      this.installPending = false;
      const value = reply?.result?.value;
      this.lastStartReason = typeof value?.reason === 'string' ? value.reason : null;
      if (!reply?.exceptionDetails && value?.ok === true) this.installed = true;
      if (this.closed || !this.valid() || !this.installed) {
        await this.cleanup();
        return false;
      }
      this.started = true;
      this.timing(`direct_video_started ${value.tag}_${value.acceleration === 'prefer-hardware' ? 'hw' : 'sw'}`, performance.timeOrigin + performance.now());
      return true;
    } catch {
      this.installPending = false;
      this.installed = true;
      await this.cleanup();
      return false;
    }
  }

  requestKey() {
    if (this.closed || !this.started) return;
    const now = performance.now();
    if (this.awaitingKey && now - this.lastKeyReqAt < 150) return;
    this.awaitingKey = true;
    this.lastKeyReqAt = now;
    void this.connection.send('Runtime.evaluate', { expression: `globalThis[${JSON.stringify(this.ctlKey)}]?.requestKey()`, ...this.contextParam(), returnByValue: true }, this.sessionId).catch(() => {});
  }

  setBitrate(bitrate) {
    if (this.closed || !this.started || !Number.isFinite(bitrate) || bitrate <= 0) return;
    this.bitrate = bitrate;
    // Row 1218 Fix 4: retune bitrate in-place without setting awaitingKey so in-flight deltas
    // encoded before configure() continue delivering seamlessly with zero stall.
    void this.connection.send('Runtime.evaluate', { expression: `globalThis[${JSON.stringify(this.ctlKey)}]?.setBitrate(${Math.round(bitrate)})`, ...this.contextParam(), returnByValue: true }, this.sessionId).catch(() => {});
  }

  park(parked) {
    if (this.closed || !this.started) return;
    if (!parked) this.awaitingKey = true;
    void this.connection.send('Runtime.evaluate', { expression: `globalThis[${JSON.stringify(this.ctlKey)}]?.setPaused(${Boolean(parked)})`, ...this.contextParam(), returnByValue: true }, this.sessionId).catch(() => {});
  }

  pause() { this.park(true); }
  resume() { this.park(false); }
  wake() {}

  async stopInPage() {
    if (!this.started && !this.installed && !this.installPending) return;
    this.started = false;
    this.installed = false;
    await this.connection.send('Runtime.evaluate', { expression: `globalThis[${JSON.stringify(this.ctlKey)}]?.stop()`, ...this.contextParam(), returnByValue: true }, this.sessionId).catch(() => {});
  }

  async cleanup() {
    this.off?.(); this.off = null;
    this.onUnregister?.(this);
    await this.stopInPage();
    await this.connection.send('Runtime.removeBinding', { name: this.bindingName }, this.sessionId).catch(() => {});
    await this.connection.send('Runtime.evaluate', { expression: `delete globalThis[${JSON.stringify(this.bindingName)}]`, ...this.contextParam(), returnByValue: true }, this.sessionId).catch(() => {});
  }

  close() {
    if (this.closing) return this.closing;
    this.closed = true;
    this.listeners.clear();
    return this.closing = this.cleanup();
  }
}

export class DirectVideoEncoder {
  constructor(source, { bitrate = 8_000_000, now = () => performance.now() } = {}) {
    this.source = source;
    this.bitrate = bitrate;
    this.now = now;
    this.lastBitrateAt = 0;
    this.closed = false;
    this.timing = null;
  }
  get backend() { return 'webcodecs'; }
  // Row 1218 Fix 4: WebCodecs retunes bitrate in-place; CreditBudget ramps must not force IDR drops.
  get liveRateControl() { return true; }
  get hardwareFallback() { return this.source.hardwareFallback; }
  async encode(image, bitrate, reset = false, _codec, _regions, { crop } = {}) {
    if (this.closed) throw Error('MD-DISPLAY: direct video encoder closed');
    if (typeof image !== 'string' || !crop?.preencoded) throw Error('MD-DISPLAY: direct video unexpected frame');
    const now = this.now();
    if (Number.isFinite(bitrate) && Math.abs(bitrate - this.bitrate) / Math.max(1, this.bitrate) >= 0.25 && (this.lastBitrateAt === 0 || now - this.lastBitrateAt >= 5000)) {
      this.bitrate = bitrate;
      this.lastBitrateAt = now;
      this.source.setBitrate(bitrate);
    }
    if ((reset || this.source.awaitingKey) && !crop.key) {
      this.source.requestKey();
      throw Object.assign(Error('MD-DISPLAY: awaiting direct keyframe'), { busy: true });
    }
    return { data_base64: image, key: Boolean(crop.key) };
  }
  async close() {
    this.closed = true;
    await this.source.close();
  }
}

// Row 3241 (C3): watch an unready <video> (readyState < 2) inside the isolated world and notify
// once it reaches readyState >= 2 AND passes a synchronous VideoFrame(el) readability probe.
// Cross-origin tainted videos fail the probe, detach immediately, and stay undisturbed on screencast.
function installDirectVideoReadyWatcher(world, args) {
  const { ctlKey, bindingName, regionId } = args;
  try {
    if (typeof VideoFrame === 'undefined' || !world || typeof world.mediaNode !== 'function') return { ok: false };
    const el = world.mediaNode(regionId);
    if (!el || !el.isConnected || el.localName !== 'video') return { ok: false };
    const emit = globalThis[bindingName];
    if (typeof emit !== 'function') return { ok: false };
    const events = ['loadeddata', 'canplay', 'playing', 'resize'];
    let done = false;
    const stop = () => {
      if (done) return;
      done = true;
      for (const ev of events) {
        try { el.removeEventListener(ev, check); } catch {}
      }
      delete globalThis[ctlKey];
    };
    const hasNativeOverlay = () => {
      if (el.controls || (typeof el.hasAttribute === 'function' && el.hasAttribute('controls'))) return true;
      const tracks = el.textTracks;
      if (tracks && typeof tracks.length === 'number') {
        for (let i = 0; i < tracks.length; i++) if (tracks[i]?.mode === 'showing') return true;
      }
      return false;
    };
    const hasBoxInset = () => {
      const st = getComputedStyle(el);
      if (!st) return false;
      for (const prop of ['paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft', 'borderTopWidth', 'borderRightWidth', 'borderBottomWidth', 'borderLeftWidth']) {
        if ((parseFloat(st[prop]) || 0) > 0) return true;
      }
      return false;
    };
    const check = () => {
      if (done) return;
      if (!el.isConnected || el.mediaKeys || hasNativeOverlay() || hasBoxInset()) { stop(); return; }
      if (el.readyState < 2 || el.videoWidth < 2 || el.videoHeight < 2) return;
      try {
        const probe = new VideoFrame(el, { timestamp: 1 });
        probe.close();
      } catch {
        // Cross-origin tainted or unreadable: keep browser protection untouched and stop watching.
        stop();
        return;
      }
      stop();
      try { emit('READY'); } catch {}
    };
    globalThis[ctlKey] = { stop };
    for (const ev of events) el.addEventListener(ev, check);
    check();
    return { ok: true };
  } catch {
    delete globalThis[ctlKey];
    return { ok: false };
  }
}

export function watchDirectVideoReady({ connection, sessionId, executionContextId, uniqueContextId = null, worldRef, regionId, onReady }) {
  const token = randomUUID().replace(/-/g, '');
  const ctlKey = `__chariox_dvr_ctl_${token}`;
  const bindingName = `__chariox_dvr_emit_${token}`;
  const contextParam = () => (uniqueContextId ? { uniqueContextId } : { contextId: executionContextId });
  let closed = false, fired = false, off = null, closing = null;
  const close = () => closing ??= (async () => {
    closed = true;
    off?.(); off = null;
    await connection.send('Runtime.evaluate', { expression: `globalThis[${JSON.stringify(ctlKey)}]?.stop()`, ...contextParam(), returnByValue: true }, sessionId).catch(() => {});
    await connection.send('Runtime.removeBinding', { name: bindingName }, sessionId).catch(() => {});
    await connection.send('Runtime.evaluate', { expression: `delete globalThis[${JSON.stringify(bindingName)}]`, ...contextParam(), returnByValue: true }, sessionId).catch(() => {});
  })();
  return {
    async start() {
      if (closed) return false;
      off = connection.subscribe(msg => {
        if (closed || msg.sessionId !== sessionId) return;
        if ((msg.method === 'Page.frameNavigated' && !msg.params?.frame?.parentId) ||
          msg.method === 'Runtime.executionContextsCleared' ||
          (msg.method === 'Runtime.executionContextDestroyed' && (
            (uniqueContextId && msg.params?.executionContextUniqueId === uniqueContextId) ||
            msg.params?.executionContextId === executionContextId
          ))) {
          void close();
          return;
        }
        if (msg.method === 'Runtime.bindingCalled' && msg.params?.name === bindingName && msg.params?.payload === 'READY') {
          if (msg.params?.executionContextId !== undefined && msg.params.executionContextId !== executionContextId) return;
          if (!fired && !closed) {
            fired = true;
            void close();
            onReady?.();
          }
        }
      });
      try {
        await connection.send('Runtime.addBinding', { name: bindingName, executionContextId }, sessionId);
        if (closed) { await close(); return false; }
        const expr = `(${installDirectVideoReadyWatcher.toString()})(${worldRef},${JSON.stringify({ ctlKey, bindingName, regionId })})`;
        const reply = await connection.send('Runtime.evaluate', { expression: expr, ...contextParam(), returnByValue: true }, sessionId);
        if (closed || reply?.exceptionDetails || reply?.result?.value?.ok !== true) { await close(); return false; }
        return true;
      } catch {
        await close();
        return false;
      }
    },
    close,
  };
}
