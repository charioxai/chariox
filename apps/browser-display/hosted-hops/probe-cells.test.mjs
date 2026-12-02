import test from 'node:test';
import assert from 'node:assert/strict';
import { buildBenchmarkKernelEnv, buildCellCarrierRecord, buildChildEnv, buildDirectKernelConfigToml, captureSettledReference, clampPhysicalRoi, compareCell, CELL_SPECS, classifyCharioxCarrier, createCarrierObserver, directKernelStateDir, evaluateResizeSample, isMirrorPageSettled, parseSelkiesStreamResolution, prepareBenchmarkKernelHome, queryLocalKernelRelayState, resolveTrialPlan, selectPostLayoutResizeSample, validateResizeTransition, waitForDirectKernelRelayRegistration } from './probe-cells.mjs';

const tabClose = CELL_SPECS.find(c => c.id === 'C5c_tab_close');

test('compareCell marks partial trials INCOMPLETE instead of PASS', () => {
  const row = compareCell(tabClose, [[118]], [[350, 360, 390]], {
    expectedRuns: 1,
    minPairedRuns: 1,
    expectedTrialsPerRun: 3,
    charioxRuns: [{ exitCode: 0, status: 'OK', carrier: 'relay' }],
    selkiesRuns: [{ exitCode: 0, status: 'OK' }],
    expectedCarrier: 'relay',
  });
  assert.equal(row.status, 'INCOMPLETE');
  assert.equal(row.chariox.failed_trials, 2);
  assert.equal(row.selkies.failed_trials, 0);
});

test('compareCell marks carrier mismatch or non-zero arm exit INCOMPLETE', () => {
  const wrongCarrier = compareCell(tabClose, [[100, 110, 120]], [[350, 360, 390]], {
    expectedRuns: 1,
    minPairedRuns: 1,
    expectedTrialsPerRun: 3,
    charioxRuns: [{ exitCode: 0, status: 'OK', carrier: 'relay' }],
    selkiesRuns: [{ exitCode: 0, status: 'OK' }],
    expectedCarrier: 'direct',
  });
  assert.equal(wrongCarrier.status, 'INCOMPLETE');
  assert.match(wrongCarrier.incomplete_reasons.join(','), /carrier=relay!=direct/);

  const badExit = compareCell(tabClose, [[100, 110, 120]], [[350, 360, 390]], {
    expectedRuns: 1,
    minPairedRuns: 1,
    expectedTrialsPerRun: 3,
    charioxRuns: [{ exitCode: 1, status: 'FAIL', carrier: 'direct' }],
    selkiesRuns: [{ exitCode: 0, status: 'OK' }],
    expectedCarrier: 'direct',
  });
  assert.equal(badExit.status, 'INCOMPLETE');
});

test('compareCell marks complete paired runs PASS when <= 0.90x P50 and P95', () => {
  const row = compareCell(tabClose, [[100, 110, 120], [105, 115, 125]], [[350, 360, 390], [340, 355, 380]], {
    expectedRuns: 2,
    minPairedRuns: 2,
    expectedTrialsPerRun: 3,
    charioxRuns: [
      { exitCode: 0, status: 'OK', carrier: 'direct' },
      { exitCode: 0, status: 'OK', carrier: 'direct' },
    ],
    selkiesRuns: [
      { exitCode: 0, status: 'OK' },
      { exitCode: 0, status: 'OK' },
    ],
    expectedCarrier: 'direct',
  });
  assert.equal(row.status, 'PASS');
  assert.equal(row.complete_pairs, 2);
});

test('resolveTrialPlan aligns default probe counts with compareCell completeness', () => {
  const plan = resolveTrialPlan({});
  assert.equal(plan.C3a_url_suggest, 6);
  assert.equal(plan.C3b_url_enter, 4);
  assert.equal(plan.C4_link_click, 3);
  assert.equal(plan.C5a_tab_switch, 4);
  assert.equal(plan.C5b_tab_new, 3);
  assert.equal(plan.C5c_tab_close, 3);
  assert.equal(plan.C6a_back, 3);
  assert.equal(plan.C6b_forward, 3);

  const armChecks = {
    expectedRuns: 1,
    minPairedRuns: 1,
    expectedCarrier: 'direct',
    charioxRuns: [{ exitCode: 0, status: 'OK', carrier: 'direct' }],
    selkiesRuns: [{ exitCode: 0, status: 'OK' }],
  };
  for (const spec of CELL_SPECS) {
    const n = plan[spec.id];
    const cSamples = Array.from({ length: n }, () => (spec.lowerIsBetter ? 50 : 60));
    const sSamples = Array.from({ length: n }, () => (spec.lowerIsBetter ? 200 : 50));
    const row = compareCell(spec, [cSamples], [sSamples], { ...armChecks, expectedTrialsPerRun: n });
    assert.equal(row.status, 'PASS', `${spec.id} should pass with default plan count ${n}`);
  }
  const c3a = CELL_SPECS.find(c => c.id === 'C3a_url_suggest');
  const lost = compareCell(c3a, [[15, 16, 17, 18]], [[170, 175, 180, 185, 190, 195]], {
    ...armChecks,
    expectedTrialsPerRun: plan.C3a_url_suggest,
  });
  assert.equal(lost.status, 'INCOMPLETE');
  assert.equal(lost.chariox.failed_trials, 2);
});

test('classifyCharioxCarrier detects WebRTC direct data channel alongside relay grant WebSocket and counts direct bytes', () => {
  const direct = classifyCharioxCarrier({
    wsUrls: ['wss://127.0.0.1:4444/relay'],
    wsSockets: [{ url: 'wss://127.0.0.1:4444/relay', downBytes: 4200, upBytes: 1800 }],
    wsDownBytes: 4200,
    wsUpBytes: 1800,
    rtcOpenCount: 1,
    rtcDownBytes: 18_500_000,
    rtcUpBytes: 950_000,
  }, { kernelPort: 5555, relayOrigin: 'https://127.0.0.1:4444' });
  assert.equal(direct.carrier, 'direct');
  assert.equal(direct.transport, 'webrtc-datachannel');
  assert.equal(direct.bytes.active_down, 18_500_000);
  assert.equal(direct.bytes.active_up, 950_000);

  const relay = classifyCharioxCarrier({
    wsUrls: ['wss://127.0.0.1:4444/relay'],
    wsSockets: [{ url: 'wss://127.0.0.1:4444/relay', downBytes: 25_000_000, upBytes: 4_000_000 }],
    wsDownBytes: 25_000_000,
    wsUpBytes: 4_000_000,
    rtcOpenCount: 0,
    rtcDownBytes: 0,
    rtcUpBytes: 0,
  }, { kernelPort: 5555, relayOrigin: 'https://127.0.0.1:4444' });
  assert.equal(relay.carrier, 'relay');
  assert.equal(relay.transport, 'relay-ws');
  assert.equal(relay.bytes.active_down, 25_000_000);
  assert.equal(relay.bytes.active_up, 4_000_000);

  const relayWithRtcProbe = classifyCharioxCarrier({
    wsUrls: ['wss://127.0.0.1:4444/relay'],
    wsSockets: [{ url: 'wss://127.0.0.1:4444/relay', downBytes: 25_000_000, upBytes: 4_000_000 }],
    wsDownBytes: 25_000_000,
    wsUpBytes: 4_000_000,
    rtcOpenCount: 1,
    rtcDownBytes: 128,
    rtcUpBytes: 64,
  }, { kernelPort: 5555, relayOrigin: 'https://127.0.0.1:4444' });
  assert.equal(relayWithRtcProbe.carrier, 'relay', 'small RTC admission traffic does not override relay-served browser data');
  assert.equal(relayWithRtcProbe.transport, 'relay-ws');

  // A relay-served mirror lane or mid-run relay fallback must not be hidden by a larger direct display stream.
  const mixedFallback = classifyCharioxCarrier({
    wsUrls: ['wss://127.0.0.1:4444/relay'],
    wsSockets: [{ url: 'wss://127.0.0.1:4444/relay', downBytes: 2_500_000, upBytes: 120_000 }],
    wsDownBytes: 2_500_000,
    wsUpBytes: 120_000,
    rtcOpenCount: 1,
    rtcDownBytes: 20_000_000,
    rtcUpBytes: 800_000,
    measuredCarrierDelta: { relayWsDown: 2_400_000, relayWsUp: 110_000, directWsDown: 0, directWsUp: 0, rtcDown: 19_500_000, rtcUp: 780_000 },
  }, { kernelPort: 5555, relayOrigin: 'https://127.0.0.1:4444', expectedCarrier: 'direct' });
  assert.equal(mixedFallback.carrier, 'mixed');
  assert.equal(mixedFallback.carrier_switch, true);
  assert.equal(mixedFallback.bytes.total_down, 22_500_000, 'total_down includes both carriers');
  assert.equal(mixedFallback.bytes.total_up, 920_000, 'total_up includes both carriers');

  // Zero measured traffic on the expected carrier must return unknown rather than falling back to bootstrap bytes.
  const emptyMeasured = classifyCharioxCarrier({
    wsUrls: ['wss://127.0.0.1:4444/relay'],
    wsSockets: [{ url: 'wss://127.0.0.1:4444/relay', downBytes: 4200, upBytes: 1800 }],
    wsDownBytes: 4200,
    wsUpBytes: 1800,
    rtcOpenCount: 1,
    rtcDownBytes: 5000,
    rtcUpBytes: 500,
    measuredCarrierDelta: { relayWsDown: 0, relayWsUp: 0, directWsDown: 0, directWsUp: 0, rtcDown: 0, rtcUp: 0 },
  }, { kernelPort: 5555, relayOrigin: 'https://127.0.0.1:4444', expectedCarrier: 'direct' });
  assert.equal(emptyMeasured.carrier, 'unknown');
  assert.equal(emptyMeasured.transport, 'unknown');

  // Per-cell route failures stay scoped to the failing cell(s), catching missing evidence and small wrong-route
  // operations without invalidating clean neighboring cells.
  const perCellSwitch = classifyCharioxCarrier({
    wsUrls: ['wss://127.0.0.1:4444/relay'],
    wsSockets: [{ url: 'wss://127.0.0.1:4444/relay', downBytes: 12_000, upBytes: 1800 }],
    wsDownBytes: 12_000,
    wsUpBytes: 1800,
    rtcOpenCount: 1,
    rtcDownBytes: 20_000_000,
    rtcUpBytes: 800_000,
    measuredCarrierDelta: { relayWsDown: 1000, relayWsUp: 500, directWsDown: 0, directWsUp: 0, rtcDown: 19_000_000, rtcUp: 700_000 },
    cellCarriers: {
      C1_click: { relayWsDown: 0, relayWsUp: 0, directWsDown: 0, directWsUp: 0, rtcDown: 50_000, rtcUp: 2000, mirrorRoute: 'direct', displayRoute: 'direct' },
      C5b_tab_new: { relayWsDown: 0, relayWsUp: 0, directWsDown: 0, directWsUp: 0, rtcDown: 0, rtcUp: 0, route: 'missing' },
      C5c_tab_close: { relayWsDown: 300, relayWsUp: 100, directWsDown: 0, directWsUp: 0, rtcDown: 10_000, rtcUp: 500, mirrorRoute: 'relay', displayRoute: 'direct' },
    },
  }, { kernelPort: 5555, relayOrigin: 'https://127.0.0.1:4444', expectedCarrier: 'direct' });
  assert.equal(perCellSwitch.carrier, 'direct', 'run carrier stays direct when only isolated cells failed route checks');
  assert.deepEqual(perCellSwitch.cell_carrier_switches.sort(), ['C5b_tab_new', 'C5c_tab_close']);

  const runCheck = {
    expectedRuns: 1,
    minPairedRuns: 1,
    expectedTrialsPerRun: 3,
    charioxRuns: [{ exitCode: 0, status: 'OK', carrier: perCellSwitch.carrier, cellCarrierSwitches: perCellSwitch.cell_carrier_switches }],
    selkiesRuns: [{ exitCode: 0, status: 'OK' }],
    expectedCarrier: 'direct',
  };
  const invalidatedClose = compareCell(tabClose, [[100, 110, 120]], [[350, 360, 390]], runCheck);
  assert.equal(invalidatedClose.status, 'INCOMPLETE');
  assert.match(invalidatedClose.incomplete_reasons.join(','), /cell_carrier_switch=C5c_tab_close/);

  const tabNew = CELL_SPECS.find(c => c.id === 'C5b_tab_new');
  const invalidatedMissing = compareCell(tabNew, [[100, 110, 120]], [[350, 360, 390]], runCheck);
  assert.equal(invalidatedMissing.status, 'INCOMPLETE');
  assert.match(invalidatedMissing.incomplete_reasons.join(','), /cell_carrier_switch=C5b_tab_new/);

  const c1Click = CELL_SPECS.find(c => c.id === 'C1_click');
  const cleanNeighbor = compareCell(c1Click, [[100, 110, 120]], [[350, 360, 390]], runCheck);
  assert.equal(cleanNeighbor.status, 'PASS', 'clean neighboring cell keeps its verdict');
});

test('isMirrorPageSettled requires exact destination URL and nonempty matching mirror document', () => {
  const targetUrl = 'https://en.wikipedia.org/wiki/Web_browser';
  assert.equal(isMirrorPageSettled({
    mode: 'mirror',
    url: 'https://en.wikipedia.org/wiki/Application_software',
    docId: 'doc-old',
    mirrorDocument: 'doc-old',
    mirrorSequence: '12',
    hasBody: true,
  }, targetUrl, true), false, 'previous page on the same host must not satisfy target URL');

  assert.equal(isMirrorPageSettled({
    mode: 'mirror',
    url: targetUrl,
    docId: '',
    mirrorDocument: '',
    mirrorSequence: '12',
    hasBody: true,
  }, targetUrl, true), false, 'absent surface document must not match');

  assert.equal(isMirrorPageSettled({
    mode: 'mirror',
    url: targetUrl,
    docId: 'doc-new',
    mirrorDocument: 'doc-old',
    mirrorSequence: '12',
    hasBody: true,
  }, targetUrl, true), false, 'mismatched iframe mirrorDocument must not match');

  assert.equal(isMirrorPageSettled({
    mode: 'mirror',
    url: `${targetUrl}#History`,
    docId: 'doc-new',
    mirrorDocument: 'doc-new',
    mirrorSequence: '14',
    hasBody: true,
  }, targetUrl, true), true, 'exact URL with nonempty matching mirrorDocument settles cleanly');
});

test('evaluateResizeSample requires confirmed target reflow without rejecting valid paints before async poll', () => {
  assert.equal(evaluateResizeSample({ latency_ms: 410 }, { confirmed: false, ms: null }), null);
  assert.equal(evaluateResizeSample({ latency_ms: null }, { confirmed: true, ms: 420 }), null);
  assert.equal(evaluateResizeSample({ latency_ms: 25, matched_target: false }, { confirmed: true, ms: 420 }), null);
  assert.equal(evaluateResizeSample({ latency_ms: 340, matched_target: true }, { confirmed: true, ms: 420 }), 340);
  assert.equal(evaluateResizeSample({ latency_ms: 460 }, { confirmed: true, ms: 420 }), 460);
});

test('validateResizeTransition rejects missing baseline, already-at-target, and stalled intermediate widths', () => {
  // Already-at-target after a missing baseline must be rejected.
  assert.equal(validateResizeTransition({ beforeW: null, afterW: 1440, expectedStartW: 1920, expectedEndW: 1440 }), false);
  assert.equal(validateResizeTransition({ beforeW: 1440, afterW: 1440, expectedStartW: 1920, expectedEndW: 1440 }), false);
  // Stalled intermediate size (1550 for calibrated 1440) must be rejected.
  assert.equal(validateResizeTransition({ beforeW: 1920, afterW: 1550, expectedStartW: 1920, expectedEndW: 1440 }), false);
  // Genuine transition between calibrated starting and ending widths passes.
  assert.equal(validateResizeTransition({ beforeW: 1905, afterW: 1425, expectedStartW: 1905, expectedEndW: 1425 }), true);
  // With explicit kernel acknowledgement, intermediate width (1460 vs ack 1440) and height-only intermediate (950 vs ack 900) are rejected.
  assert.equal(validateResizeTransition({ beforeW: 1920, afterW: 1460, expectedStartW: 1920, expectedEndW: 1440, afterH: 900, ackW: 1440, ackH: 900 }), false);
  assert.equal(validateResizeTransition({ beforeW: 1920, afterW: 1440, expectedStartW: 1920, expectedEndW: 1440, afterH: 950, ackW: 1440, ackH: 900 }), false);
  assert.equal(validateResizeTransition({ beforeW: 1920, afterW: 1440, expectedStartW: 1920, expectedEndW: 1440, afterH: 900, ackW: 1440, ackH: 900 }), true);
});

test('buildCellCarrierRecord tolerates direct grant renewal, catches relay fallback, records missing snapshots, and keeps clean neighbors PASS', () => {
  // Healthy direct cell overlapping a short-lived direct grant renewal on Relay WS (relayWsDown/Up bumped,
  // but relayMirrorFrames and relayDisplayFrames remain 0 because the renewal socket closed cleanly).
  const directWithGrantRenewal = buildCellCarrierRecord(
    { relayWsDown: 200, relayWsUp: 100, relayMirrorFrames: 0, relayDisplayFrames: 0, directWsDown: 0, directWsUp: 0, rtcDown: 10_000, rtcUp: 1000, rtcOpen: 1, rtcCloseCount: 0 },
    { relayWsDown: 1100, relayWsUp: 800, relayMirrorFrames: 0, relayDisplayFrames: 0, directWsDown: 0, directWsUp: 0, rtcDown: 60_000, rtcUp: 3000, rtcOpen: 1, rtcCloseCount: 0 },
    { mirrorUsed: true, displayUsed: false },
  );
  assert.equal(directWithGrantRenewal.route, 'direct', 'direct grant renewal must not mark a clean RTC cell mixed');
  assert.equal(directWithGrantRenewal.mirrorRoute, 'direct');

  // Small off-route relay display subscription (client_subscribe / daemon_event) alongside direct traffic is caught.
  const relayDisplayFallback = buildCellCarrierRecord(
    { relayWsDown: 200, relayWsUp: 100, relayMirrorFrames: 0, relayDisplayFrames: 0, directWsDown: 0, directWsUp: 0, rtcDown: 10_000, rtcUp: 1000, rtcOpen: 1, rtcCloseCount: 0 },
    { relayWsDown: 500, relayWsUp: 250, relayMirrorFrames: 0, relayDisplayFrames: 1, directWsDown: 0, directWsUp: 0, rtcDown: 20_000, rtcUp: 1500, rtcOpen: 1, rtcCloseCount: 0 },
    { mirrorUsed: true, displayUsed: true },
  );
  assert.equal(relayDisplayFallback.route, 'mixed');
  assert.equal(relayDisplayFallback.mirrorRoute, 'direct');
  assert.equal(relayDisplayFallback.displayRoute, 'mixed');

  const missingSnap = buildCellCarrierRecord(null, null);
  assert.equal(missingSnap.route, 'missing');

  // Even when measuredCarrierDelta saw the leaked cell's relay frame, clean neighboring cells keep PASS.
  const classified = classifyCharioxCarrier({
    wsUrls: ['wss://127.0.0.1:4444/relay'],
    wsSockets: [{ url: 'wss://127.0.0.1:4444/relay', downBytes: 12_000, upBytes: 2000 }],
    wsDownBytes: 12_000,
    wsUpBytes: 2000,
    rtcOpenCount: 1,
    rtcDownBytes: 20_000_000,
    rtcUpBytes: 800_000,
    measuredCarrierDelta: { relayWsDown: 5000, relayWsUp: 1000, relayDataFrames: 1, directWsDown: 0, directWsUp: 0, rtcDown: 19_000_000, rtcUp: 700_000 },
    cellCarriers: {
      C1_click: directWithGrantRenewal,
      C5c_tab_close: relayDisplayFallback,
      C5b_tab_new: missingSnap,
    },
  }, { kernelPort: 5555, relayOrigin: 'https://127.0.0.1:4444', expectedCarrier: 'direct' });
  assert.equal(classified.carrier, 'direct', 'scoped cell failures do not poison clean neighboring cells');
  assert.deepEqual(classified.cell_carrier_switches.sort(), ['C5b_tab_new', 'C5c_tab_close']);

  const runChecks = {
    expectedRuns: 1,
    minPairedRuns: 1,
    expectedTrialsPerRun: 3,
    charioxRuns: [{ exitCode: 0, status: 'OK', carrier: classified.carrier, cellCarrierSwitches: classified.cell_carrier_switches }],
    selkiesRuns: [{ exitCode: 0, status: 'OK' }],
    expectedCarrier: 'direct',
  };
  assert.equal(compareCell(CELL_SPECS.find(c => c.id === 'C1_click'), [[100, 110, 120]], [[350, 360, 390]], runChecks).status, 'PASS');
  assert.equal(compareCell(tabClose, [[100, 110, 120]], [[350, 360, 390]], runChecks).status, 'INCOMPLETE');
  assert.equal(compareCell(CELL_SPECS.find(c => c.id === 'C5b_tab_new'), [[100, 110, 120]], [[350, 360, 390]], runChecks).status, 'INCOMPLETE');
});

test('clampPhysicalRoi keeps every crop within the 512px physical sampler limit at DPR1 and DPR2', () => {
  const dpr1 = clampPhysicalRoi({ x: 420, y: 240, width: 360, height: 180 }, 1);
  assert.deepEqual(dpr1, { x: 420, y: 240, width: 360, height: 180 });
  assert.ok(dpr1.width * 1 <= 512 && dpr1.height * 1 <= 512);

  const dpr2 = clampPhysicalRoi({ x: 420, y: 240, width: 360, height: 180 }, 2);
  assert.deepEqual(dpr2, { x: 420, y: 240, width: 250, height: 180 });
  assert.ok(dpr2.width * 2 <= 512 && dpr2.height * 2 <= 512);

  const dpr3 = clampPhysicalRoi({ x: 10, y: 10, width: 320, height: 320 }, 3);
  assert.ok(dpr3.width * 3 <= 512 && dpr3.height * 3 <= 512);
});

test('createCarrierObserver isolates local-auth renewals across cell boundaries, ignores background Room/inventory traffic, catches separate-cell relay fallbacks, and tracks browser mirror vs display lanes independently', () => {
  const obs = createCarrierObserver({ kernelPort: 5555, relayOrigin: 'https://127.0.0.1:4444' });
  const enc = new TextEncoder();
  const dcFrame = (text) => {
    const body = enc.encode(text);
    const out = new Uint8Array(body.length + 1);
    out[0] = 0; // frameLast
    out.set(body, 1);
    return out;
  };
  const cxr2Response = (requestId) => {
    const hdr = enc.encode(JSON.stringify({ kind: 'client_response', request_id: requestId, sender_public_key: 'pk', nonce: '0123456789abcdef' }));
    const body = new Uint8Array(8 + hdr.length + 16);
    body.set([67, 88, 82, 50]); // CXR2
    new DataView(body.buffer).setUint32(4, hdr.length);
    body.set(hdr, 8);
    return body.buffer;
  };
  const cxr1Event = (subscriptionId) => {
    const hdr = enc.encode(JSON.stringify({ kind: 'client_event', subscription_id: subscriptionId, event_id: 1, sender_public_key: 'pk', nonce: '0123456789abcdef' }));
    const body = new Uint8Array(8 + hdr.length + 16);
    body.set([67, 88, 82, 49]); // CXR1
    new DataView(body.buffer).setUint32(4, hdr.length);
    body.set(hdr, 8);
    return body.buffer;
  };

  const chId = obs.onRtcOpen('chariox');
  const relayWs = obs.onWsOpen('wss://127.0.0.1:4444/relay');

  // Register one real browser display subscription and one unrelated inventory subscription.
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'disp-sub-1', subscription_scope: 'kernel_browser_display' })), true);
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_subscribe', subscription_id: 'inv-sub-1', subscription_scope: 'kernel_resources' }), true);

  // Cell A: clean direct mirror cell + direct-grant renewal REQUEST starts before Cell A ends (still open!)
  // + unrelated background Room/inventory relay traffic -> none of it taints Cell A.
  const aStart = obs.snapshot('mirror');
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_request', request_id: 'kb-mirror:m-1' })), true);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_response', request_id: 'kb-mirror:m-1' })), false);
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_request', request_id: 'health-uuid-1', encrypted_request: {} }), true);
  obs.onWsFrame(relayWs, cxr1Event('inv-sub-1'), false);
  const renewWs = obs.onWsOpen('wss://127.0.0.1:4444/relay');
  obs.onWsFrame(renewWs, JSON.stringify({ kind: 'client_request', request_id: 'local-auth:r1', encrypted_request: {} }), true);
  const aEnd = obs.snapshot('mirror');
  const cellA = buildCellCarrierRecord(aStart, aEnd, { mirrorUsed: true, displayUsed: false });
  assert.equal(cellA.route, 'direct', 'open local-auth renewal and background inventory/health traffic must not taint Cell A');
  assert.equal(cellA.mirrorRoute, 'direct');
  assert.equal(cellA.relayMirrorFrames, 0);
  assert.equal(cellA.relayAuthFrames, 1);

  // Cell B: renewal binary CXR2 response arrives here, AND a real kb-mirror relay RPC fallback happens on relayWs -> caught, never masked!
  const bStart = obs.snapshot('mirror');
  obs.onWsFrame(renewWs, cxr2Response('local-auth:r1'), false);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_request', request_id: 'kb-mirror:m-2' })), true);
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_request', request_id: 'kb-mirror:fallback-1', encrypted_request: {} }), true);
  obs.onWsFrame(relayWs, cxr2Response('kb-mirror:fallback-1'), false);
  const bEnd = obs.snapshot('mirror');
  const cellB = buildCellCarrierRecord(bStart, bEnd, { mirrorUsed: true, displayUsed: false });
  assert.equal(cellB.route, 'mixed', 'renewal completion must never mask a real relay fallback in Cell B');
  assert.equal(cellB.mirrorRoute, 'mixed');
  assert.equal(cellB.relayMirrorFrames, 2);

  // Cell C: direct mirror + background inventory events on WebRTC must NOT satisfy displayRoute when browser display falls back to relay CXR1.
  const cStart = obs.snapshot('mirror');
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_request', request_id: 'kb-mirror:m-3' })), true);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'inv-sub-1' })), false);
  obs.onWsFrame(relayWs, cxr1Event('disp-sub-1'), false);
  const cEnd = obs.snapshot('mirror');
  const cellC = buildCellCarrierRecord(cStart, cEnd, { mirrorUsed: true, displayUsed: true });
  assert.equal(cellC.mirrorRoute, 'direct');
  assert.equal(cellC.displayRoute, 'relay', 'background inventory events and direct mirror traffic must not satisfy display lane');
  assert.equal(cellC.route, 'mixed');

  // Cell D: Chrome band events, page subscription registration, display control ACKs, AND frames on an
  // unmeasured second page binding arriving LAST must NOT satisfy displayRoute for the measured display.
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'kb-chrome:band-1', session_id: 'host-chrome-1', subscription_scope: 'kernel_browser_display' })), true);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'kb-page:w1', session_id: 'host-display-measured', subscription_scope: 'kernel_browser_display' })), true);
  const d0 = obs.snapshot('video', { displaySubId: 'host-display-measured' });
  // Unrelated region/page registers AFTER the measured display and receives direct frames.
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'kb-page:w-other', session_id: 'host-display-other', subscription_scope: 'kernel_browser_display' })), true);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_request', request_id: 'kb-display-ctl:ack-1' })), true);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_response', request_id: 'kb-display-ctl:ack-1' })), false);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'kb-chrome:band-1' })), false);
  obs.onWsFrame(relayWs, cxr1Event('kb-chrome:band-1'), false);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'kb-page:w-other' })), false);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'inv-sub-1' })), false);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_request', request_id: 'state-poll-uuid' })), true);
  const d1 = obs.snapshot('video', { displaySubId: 'host-display-measured' });
  assert.equal(buildCellCarrierRecord(d0, d1, { mirrorUsed: false, displayUsed: true }).displayRoute, 'missing', 'an unmeasured registration arriving last must not satisfy displayRoute for the measured display');
  assert.equal(buildCellCarrierRecord(d0, d1, { mirrorUsed: true, displayUsed: false }).mirrorRoute, 'missing', 'untagged state polls and display control requests must not satisfy mirrorRoute');
  // Actual inbound frame on the measured logical display satisfies direct display.
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'kb-page:w1' })), false);
  const d2 = obs.snapshot('video', { displaySubId: 'host-display-measured' });
  const cellD = buildCellCarrierRecord(d1, d2, { mirrorUsed: false, displayUsed: true });
  assert.equal(cellD.displayRoute, 'direct');
  assert.equal(cellD.route, 'direct');

  // Cell E: relay-to-direct handover on the measured display re-registers a fresh wire ID for the same
  // logical session_id; evidence across both wire registrations stays unified so the mid-cell switch is caught.
  const e0 = obs.snapshot('video', { displaySubId: 'host-display-measured', requireExplicitDisplayId: true });
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_subscribe', subscription_id: 'kb-page:w-relay', session_id: 'host-display-measured', subscription_scope: 'kernel_browser_display' }), true);
  obs.onWsFrame(relayWs, cxr1Event('kb-page:w-relay'), false);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'kb-page:w-direct', session_id: 'host-display-measured', subscription_scope: 'kernel_browser_display' })), true);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'kb-page:w-direct' })), false);
  const e1 = obs.snapshot('video', { displaySubId: 'host-display-measured', requireExplicitDisplayId: true });
  const cellE = buildCellCarrierRecord(e0, e1, { mirrorUsed: false, displayUsed: true });
  assert.equal(cellE.displayRoute, 'mixed', 'relay-to-direct handover during a cell must be detected across fresh wire IDs');
  assert.equal(cellE.route, 'mixed');

  // Cell F: display failure reconnect replaces the kernel subscription ID (old relay ID -> new direct ID).
  // Tracking both IDs on the measured surface catches the mixed interval; missing measured ID with live unrelated traffic stays missing.
  const f0 = obs.snapshot('video', { displaySubIds: ['host-display-old'], requireExplicitDisplayId: true });
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_subscribe', subscription_id: 'kb-page:old-w', session_id: 'host-display-old', subscription_scope: 'kernel_browser_display' }), true);
  obs.onWsFrame(relayWs, cxr1Event('kb-page:old-w'), false);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'kb-page:new-w', session_id: 'host-display-new', subscription_scope: 'kernel_browser_display' })), true);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'kb-page:new-w' })), false);
  const f1 = obs.snapshot('video', { displaySubIds: ['host-display-new'], requireExplicitDisplayId: true });
  const cellF = buildCellCarrierRecord(f0, f1, { mirrorUsed: false, displayUsed: true });
  assert.equal(cellF.displayRoute, 'mixed', 'subscription replacement with relay on old ID and direct on new ID must be caught');
  const m0 = obs.snapshot('video', { displaySubIds: [], requireExplicitDisplayId: true });
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'kb-page:w-other' })), false);
  const m1 = obs.snapshot('video', { displaySubIds: [], requireExplicitDisplayId: true });
  assert.equal(buildCellCarrierRecord(m0, m1, { mirrorUsed: false, displayUsed: true }).displayRoute, 'missing', 'missing measured surface ID must not fall back to unrelated live registration');
});

test('captureSettledReference binds to acknowledged source dimensions, supports capped panes, and recaptures on delayed reflow', async () => {
  let clock = 0;
  const sleep = async (ms) => { clock += ms; };
  const now = () => clock;
  // Capped pane: viewer requests 3000px, kernel acknowledges 2560px; source moves 1920 -> 2560 and settles cleanly.
  const refCapped = await captureSettledReference({
    readWidth: async () => (clock < 400 ? 1920 : 2560),
    readAckWidth: async () => (clock < 200 ? null : 2560),
    capture: async () => 'ref-capped.png',
    wantW: 3000,
    tolerancePx: 0,
    settleMs: 350,
    postWaitMs: 500,
    postConfirmMs: 150,
    pollMs: 50,
    timeoutMs: 5000,
    sleep,
    now,
  });
  assert.deepEqual(refCapped, { width: 2560, file: 'ref-capped.png' }, 'capped pane must calibrate cleanly against acknowledged 2560');

  // Transient width (1460) inside old 32px band is rejected when kernel acknowledges 1440; waits for exact 1440.
  clock = 0;
  const refExact = await captureSettledReference({
    readWidth: async () => (clock < 2000 ? 1460 : 1440),
    readAckWidth: async () => 1440,
    capture: async () => 'ref-exact.png',
    wantW: 1440,
    prevW: 1920,
    tolerancePx: 0,
    settleMs: 350,
    postWaitMs: 500,
    postConfirmMs: 150,
    pollMs: 50,
    timeoutMs: 5000,
    sleep,
    now,
  });
  assert.deepEqual(refExact, { width: 1440, file: 'ref-exact.png' }, 'must reject transient 1460 and wait for acknowledged 1440');

  // Width moving after capture (during postConfirmMs) triggers a clean recapture.
  clock = 0;
  let capCount = 0;
  let widthNow = 1440;
  let ackNow = 1440;
  const ref2 = await captureSettledReference({
    readWidth: async () => widthNow,
    readAckWidth: async () => ackNow,
    capture: async () => `ref2-${++capCount}.png`,
    wantW: 1440,
    prevW: 1920,
    tolerancePx: 0,
    settleMs: 350,
    postWaitMs: 500,
    postConfirmMs: 150,
    pollMs: 50,
    timeoutMs: 5000,
    sleep: async (ms) => {
      clock += ms;
      if (capCount === 1 && widthNow === 1440) { widthNow = 1438; ackNow = 1438; }
    },
    now,
  });
  assert.deepEqual(ref2, { width: 1438, file: 'ref2-2.png' }, 'must recapture when acknowledged width shifts right after capture');

  // Height-gated calibration waits until BOTH width and height match acknowledged dimensions.
  clock = 0;
  const refWH = await captureSettledReference({
    readWidth: async () => 1440,
    readAckWidth: async () => 1440,
    readHeight: async () => (clock < 1500 ? 1080 : 900),
    readAckHeight: async () => 900,
    capture: async () => 'ref-wh.png',
    wantW: 1440,
    wantH: 900,
    prevW: 1920,
    tolerancePx: 0,
    settleMs: 350,
    postWaitMs: 200,
    postConfirmMs: 100,
    pollMs: 50,
    timeoutMs: 5000,
    sleep,
    now,
  });
  assert.deepEqual(refWH, { width: 1440, height: 900, file: 'ref-wh.png' }, 'must wait for acknowledged height as well as width');
});

test('C9 height validation rejects absent height when ackH is finite and rejects pre-height crop matches', () => {
  // Absent afterH when ackH is finite must fail (never silently pass).
  assert.equal(validateResizeTransition({ beforeW: 1920, afterW: 1440, expectedStartW: 1920, expectedEndW: 1440, afterH: null, ackW: 1440, ackH: 900 }), false);
  // Height-only transition validates when height moves and matches ackH.
  assert.equal(validateResizeTransition({ beforeW: 1440, afterW: 1440, expectedStartW: 1440, expectedEndW: 1440, beforeH: 1080, afterH: 900, expectedStartH: 1080, expectedEndH: 900, ackW: 1440, ackH: 900 }), true);
  // Crop match occurring while layout was still proven not at target (latency_ms < lastNotAtTargetMs) is rejected.
  assert.equal(evaluateResizeSample({ latency_ms: 45, matched_target: true }, { confirmed: true, ms: 260, lastNotAtTargetMs: 200 }), null);
  assert.equal(evaluateResizeSample({ latency_ms: 235, matched_target: true }, { confirmed: true, ms: 260, lastNotAtTargetMs: 200 }), 235);

  // Continuous post-layout correlation skips an intermediate crop match before confirmedAt and keeps the later valid paint.
  // With pixel-probe target_matches suppressing stationary held crops and sub-threshold flicker
  // (requiring frame_diff >= threshold and frame_columns >= columns), an intermediate crop held across
  // confirmedAt emits only its initial presentation (1110ms) and is rejected, whereas a distinct final paint (1135ms) passes.
  const t0 = 1000;
  assert.equal(
    selectPostLayoutResizeSample([{ at: 1110, frame_diff: 400 }, { at: 1135, frame_diff: 120 }], t0, { confirmed: true, confirmedAt: 1120 }),
    135,
    'must ignore intermediate match at 110ms and score final post-layout paint at 135ms',
  );
  assert.equal(
    selectPostLayoutResizeSample([{ at: 1110, frame_diff: 400 }], t0, { confirmed: true, confirmedAt: 1120 }),
    null,
    'must reject when an intermediate crop stays held across confirmation with no distinct post-layout paint',
  );
  // Selkies between-poll reflow: ACK at 1100ms, last mismatching poll at 1100ms, intermediate crop at 1110ms,
  // actual source resize event at 1120ms before the 1125ms poll -> confirmedAt = max(1100, 1120) = 1120ms rejects 1110ms.
  const selkiesReflowBetweenPolls = { confirmed: true, confirmedAt: Math.max(1100, 1120) };
  assert.equal(
    selectPostLayoutResizeSample([{ at: 1110, frame_diff: 400 }], t0, selkiesReflowBetweenPolls, { allowAlreadySettled: false, settledAtEnd: true }),
    null,
    'Selkies between-poll source reflow at 1120ms must reject an intermediate 1110ms crop even if held through end',
  );
  assert.equal(
    selectPostLayoutResizeSample([{ at: 1110, frame_diff: 400 }, { at: 1145, frame_diff: 180 }], t0, selkiesReflowBetweenPolls),
    145,
    'Selkies between-poll source reflow scores the distinct post-reflow paint at 1145ms',
  );
  // Chariox local-layout DOM mirror: when local CSS already painted the exact final settled target before
  // layout_delta arrived and the post-apply compositor frames stayed settled through end, score presentedAfterConfirmAt.
  // Chariox local-CSS DOM mirror already pixel-identical through post-apply confirmation:
  // requires timestamped target_intervals covering presentedAfterConfirmAt continuously through end.
  assert.equal(
    selectPostLayoutResizeSample(
      [{ at: 1075, frame_diff: 400 }],
      t0,
      { confirmed: true, confirmedAt: 1180, presentedAfterConfirmAt: 1212 },
      { allowAlreadySettled: true, settledAtEnd: true, targetIntervals: [{ start: 1075, end: 1700 }] },
    ),
    212,
    'local-CSS DOM mirror with unbroken target interval through presentedAfterConfirmAt and end scores presentedAfterConfirmAt',
  );
  assert.equal(
    selectPostLayoutResizeSample(
      [{ at: 1075, frame_diff: 400 }],
      t0,
      { confirmed: true, confirmedAt: 1180, presentedAfterConfirmAt: 1212 },
      { allowAlreadySettled: true, settledAtEnd: true, targetIntervals: [{ start: 1075, end: 1150 }, { start: 1500, end: 1700 }] },
    ),
    null,
    'interrupted match that disappeared before presentedAfterConfirmAt and reappeared later must be rejected',
  );
  assert.equal(
    selectPostLayoutResizeSample(
      [{ at: 1075, frame_diff: 400 }],
      t0,
      { confirmed: true, confirmedAt: 1180, presentedAfterConfirmAt: 1212 },
      { allowAlreadySettled: true, settledAtEnd: false, targetIntervals: [{ start: 1075, end: 1300 }] },
    ),
    null,
    'must reject if target did not remain settled through end',
  );
});

test('parseSelkiesStreamResolution uses server-realized stream_resolution and ignores foreign displays or invalid messages', () => {
  assert.deepEqual(
    parseSelkiesStreamResolution(JSON.stringify({ type: 'stream_resolution', width: 1440, height: 900 }), 1),
    { physicalWidth: 1440, physicalHeight: 900, width: 1440, height: 900 },
  );
  assert.deepEqual(
    parseSelkiesStreamResolution(JSON.stringify({ type: 'stream_resolution', width: 2560, height: 1600, displayId: 'primary' }), 2),
    { physicalWidth: 2560, physicalHeight: 1600, width: 1280, height: 800 },
  );
  assert.equal(parseSelkiesStreamResolution(JSON.stringify({ type: 'stream_resolution', width: 1920, height: 1080, displayId: 'secondary' }), 1), null);
  assert.equal(parseSelkiesStreamResolution(JSON.stringify({ type: 'system_stats', width: 1920, height: 1080 }), 1), null);
  assert.equal(parseSelkiesStreamResolution('not-json', 1), null);
});

test('C10b displayWindow isolates measured stage traffic to the exact pixel interval and excludes unrelated regions and post-cutoff frames', () => {
  let clock = 1000;
  const obs = createCarrierObserver({ relayOrigin: 'https://relay.example', kernelPort: 5555, now: () => clock });
  const enc = new TextEncoder();
  const dcFrame = (text) => {
    const body = enc.encode(text);
    const out = new Uint8Array(body.length + 1);
    out[0] = 0;
    out.set(body, 1);
    return out;
  };
  const cxr1Event = (subscriptionId) => {
    const hdr = enc.encode(JSON.stringify({ kind: 'client_event', subscription_id: subscriptionId, event_id: 1, sender_public_key: 'pk', nonce: '0123456789abcdef' }));
    const body = new Uint8Array(8 + hdr.length + 16);
    body.set([67, 88, 82, 49]);
    new DataView(body.buffer).setUint32(4, hdr.length);
    body.set(hdr, 8);
    return body.buffer;
  };
  const relayWs = obs.onWsOpen('wss://relay.example/ws');
  const chId = obs.onRtcOpen('chariox');
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'sub-stage', subscription_scope: 'kernel_browser_display' })), true);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'sub-unrelated', subscription_scope: 'kernel_browser_display' })), true);
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_subscribe', subscription_id: 'sub-stage-relay', subscription_scope: 'kernel_browser_display' }), true);

  const start = obs.snapshot('mirror', { displaySubIds: ['sub-stage'], requireExplicitDisplayId: true });
  // Unrelated region receives frames inside [1000, 5000] while stage receives none yet.
  clock = 2000;
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'sub-unrelated' })), false);
  // A frame on sub-stage arrives JUST AFTER the pixel cutoff (5005 > 5000) before end snapshot runs.
  clock = 5005;
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'sub-stage' })), false);
  const end = obs.snapshot('mirror', { displaySubIds: ['sub-stage'], requireExplicitDisplayId: true });

  // Strict [1000, 5000] window on sub-stage excludes BOTH unrelated region frames AND the post-cutoff frame at 5005.
  const emptyWin = obs.displayWindow(1000, 5000, ['sub-stage']);
  const missingStage = buildCellCarrierRecord(start, end, { mirrorUsed: false, displayUsed: true, displaySubIds: ['sub-stage'], displayWindow: emptyWin });
  assert.equal(missingStage.displayRoute, 'missing', 'unrelated region traffic and post-cutoff frames must not satisfy C10b');
  assert.equal(missingStage.directDisplayFrames, 0);

  // Transient relay attachment inside [1000, 5000] alongside direct stage frames is caught as mixed.
  clock = 3000;
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'sub-stage' })), false);
  obs.onWsFrame(relayWs, cxr1Event('sub-stage-relay'), false);
  const mixedWin = obs.displayWindow(1000, 5000, [
    { subId: 'sub-stage', startMs: 1000, endMs: 5000 },
    { subId: 'sub-stage-relay', startMs: 2500, endMs: 3500 },
  ]);
  const caught = buildCellCarrierRecord(start, end, { mirrorUsed: false, displayUsed: true, displaySubIds: ['sub-stage', 'sub-stage-relay'], displayWindow: mixedWin, requireDisplayWindow: true });
  assert.equal(caught.displayRoute, 'mixed', 'transient relay display attachment inside the interval must be detected');
  assert.equal(caught.relayDisplayFrames, 1);
  assert.equal(caught.directDisplayFrames, 1);

  // Paint-mode switch across cutoff: a fallback subscription that received a frame at 4990 BEFORE becoming
  // active at 5010 (after the 5000 cutoff) has an empty intersection with [1000, 5000] and gets 0 credit
  // even when marked activatedByPresentation=true.
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_subscribe', subscription_id: 'sub-fallback', subscription_scope: 'kernel_browser_display' }), true);
  clock = 4990;
  obs.onWsFrame(relayWs, cxr1Event('sub-fallback'), false);
  const switchAcrossCutoff = obs.displayWindow(1000, 5000, [
    { subId: 'sub-stage', startMs: 1000, endMs: 5000, activatedByPresentation: false },
    { subId: 'sub-fallback', startMs: 5010, endMs: 5050, activatedByPresentation: true },
  ]);
  assert.equal(switchAcrossCutoff.relayDisplayFrames, 0, 'frame on a fallback presented only after cutoff must not be credited');
  assert.equal(switchAcrossCutoff.directDisplayFrames, 1);

  // Fallback activating frame presented INSIDE [1000, 5000]: relay frame arrives at 2000, viewer presents it
  // and switches paintMode to video at 2015, then returns to direct at 2200 -> that single activating relay
  // frame MUST be credited so the run cannot report clean direct.
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_subscribe', subscription_id: 'sub-fallback-in', subscription_scope: 'kernel_browser_display' }), true);
  clock = 2000;
  obs.onWsFrame(relayWs, cxr1Event('sub-fallback-in'), false);
  const presentedInsideWindow = obs.displayWindow(1000, 5000, [
    { subId: 'sub-stage', startMs: 1000, endMs: 2015, activatedByPresentation: false },
    { subId: 'sub-fallback-in', startMs: 2015, endMs: 2200, activatedByPresentation: true },
    { subId: 'sub-stage', startMs: 2200, endMs: 5000, activatedByPresentation: false },
  ]);
  assert.equal(presentedInsideWindow.relayDisplayFrames, 1, 'activating relay frame presented inside [start, end] must be credited');
  assert.equal(presentedInsideWindow.directDisplayFrames, 1);
  const mixedFallback = buildCellCarrierRecord(start, end, {
    mirrorUsed: false,
    displayUsed: true,
    displaySubIds: ['sub-stage', 'sub-fallback-in'],
    displayWindow: presentedInsideWindow,
    requireDisplayWindow: true,
  });
  assert.equal(mixedFallback.displayRoute, 'mixed', 'single activating relay frame presented inside interval must mark C10b mixed');

  // Two queued frames on different carriers: relay frame (event_id=10) arrives first, then a newer
  // direct frame (event_id=11) arrives before the canvas presents event_id=10. Exact presentation join
  // credits the presented relay frame (event_id=10), never the queued direct frame (event_id=11).
  const cxr1WithId = (subscriptionId, eventId) => {
    const hdr = enc.encode(JSON.stringify({ kind: 'client_event', subscription_id: subscriptionId, event_id: eventId, sender_public_key: 'pk', nonce: '0123456789abcdef' }));
    const body = new Uint8Array(8 + hdr.length + 16);
    body.set([67, 88, 82, 49]);
    new DataView(body.buffer).setUint32(4, hdr.length);
    body.set(hdr, 8);
    return body.buffer;
  };
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_subscribe', subscription_id: 'sub-q-relay', session_id: 'sub-queued', subscription_scope: 'kernel_browser_display' }), true);
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'sub-q-direct', session_id: 'sub-queued', subscription_scope: 'kernel_browser_display' })), true);
  clock = 2000;
  obs.onWsFrame(relayWs, cxr1WithId('sub-q-relay', 10), false);
  clock = 2005;
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'sub-q-direct', event_id: 11 })), false);
  const queuedJoin = obs.displayWindow(1000, 5000, [
    { subId: 'sub-stage', startMs: 1000, endMs: 2015 },
    { subId: 'sub-queued', startMs: 2015, endMs: 2200, presentedFrames: [{ subId: 'sub-queued', eventId: 10, sequence: 10, at: 2015 }] },
    { subId: 'sub-stage', startMs: 2200, endMs: 5000 },
  ]);
  assert.equal(queuedJoin.relayDisplayFrames, 1, 'presented relay frame event_id=10 must be credited even when direct event_id=11 arrived earlier in queue');
  assert.equal(queuedJoin.directDisplayFrames, 1, 'queued unpresented direct frame event_id=11 must not be credited');
  const mixedQueued = buildCellCarrierRecord(start, end, {
    mirrorUsed: false,
    displayUsed: true,
    displaySubIds: ['sub-stage', 'sub-queued'],
    displayWindow: queuedJoin,
    requireDisplayWindow: true,
  });
  assert.equal(mixedQueued.displayRoute, 'mixed', 'presented relay frame amidst queued direct frame must mark C10b mixed');

  // Reconnect negotiated before cutoff whose first frame only presents AFTER cutoff (5020 > 5000) gets 0 credit.
  obs.onWsFrame(relayWs, JSON.stringify({ kind: 'client_subscribe', subscription_id: 'sub-late-reconn', subscription_scope: 'kernel_browser_display' }), true);
  clock = 4995;
  obs.onWsFrame(relayWs, cxr1WithId('sub-late-reconn', 99), false);
  const lateReconnect = obs.displayWindow(1000, 5000, [
    { subId: 'sub-stage', startMs: 1000, endMs: 5000 },
    { subId: 'sub-late-reconn', startMs: 4990, endMs: 5050, presentedFrames: [{ subId: 'sub-late-reconn', eventId: 99, sequence: 1, at: 5020 }] },
  ]);
  assert.equal(lateReconnect.relayDisplayFrames, 0, 'reconnect negotiated before cutoff whose first frame presents after cutoff must get 0 credit');
  assert.equal(lateReconnect.directDisplayFrames, 1);

  // Short-lived relay-backed replacement stage during a same-document Mirror2 reset (sub-stage -> sub-stage-relay -> sub-stage):
  // when observed across [2600, 3100], its relay frame at 3000 is caught even though final read sees sub-stage again.
  const resetReplacement = obs.displayWindow(1000, 5000, [
    { subId: 'sub-stage', startMs: 1000, endMs: 2600 },
    { subId: 'sub-stage-relay', startMs: 2600, endMs: 3100 },
    { subId: 'sub-stage', startMs: 3100, endMs: 5000 },
  ]);
  assert.equal(resetReplacement.relayDisplayFrames, 1, 'short-lived relay-backed replacement stage during Mirror2 reset must be credited');
  assert.equal(resetReplacement.directDisplayFrames, 0);

  // Missing window read with requireDisplayWindow=true fails closed to displayRoute=missing instead of cumulative counters.
  const failedWin = buildCellCarrierRecord(start, end, { mirrorUsed: false, displayUsed: true, displaySubIds: ['sub-stage'], displayWindow: null, requireDisplayWindow: true });
  assert.equal(failedWin.displayRoute, 'missing', 'failed displayWindow read must not fall back to cumulative counters');
  assert.equal(failedWin.directDisplayFrames, 0);

  // Inbound wire event arriving AFTER presentation timestamp (ev.at > pf.at) must not be joined via displayWindow()
  // even when subscription_id and numeric event_id match.
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_subscribe', subscription_id: 'sub-late-ev', session_id: 'sub-late', subscription_scope: 'kernel_browser_display' })), true);
  clock = 2030;
  obs.onRtcFrame(chId, dcFrame(JSON.stringify({ kind: 'client_event', subscription_id: 'sub-late-ev', event_id: 99 })), false);
  const lateJoin = obs.displayWindow(1000, 5000, [
    {
      subId: 'sub-late',
      startMs: 1000,
      endMs: 5000,
      activatedByPresentation: false,
      presentedFrames: [{ subId: 'sub-late', eventId: 99, sequence: null, at: 2020 }],
    },
  ]);
  assert.equal(lateJoin.directDisplayFrames, 0, 'displayWindow must not join an inbound event whose arrival time is after pf.at');
  assert.equal(lateJoin.relayDisplayFrames, 0);
});

test('pixel-probe.py target_matches suppresses held intermediate crop and sub-threshold flicker while emitting distinct final paint', async () => {
  const { execFileSync } = await import('node:child_process');
  const { fileURLToPath } = await import('node:url');
  const path = await import('node:path');
  const probePy = path.join(path.dirname(fileURLToPath(import.meta.url)), 'pixel-probe.py');
  const script = `
import importlib.util, json
spec = importlib.util.spec_from_file_location("pixel_probe", ${JSON.stringify(probePy)})
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
try:
  import numpy as np
  h, w = 40, 40
  base = np.zeros((h, w, 4), dtype=np.uint8)
  active = {
    'roi': [0, 0, w, h], 'base': base, 'last': base.copy(), 'changes': [],
    'was_target_ok': False, 'threshold': 20, 'columns': 4, 'caret_columns': 2,
    'mask': np.zeros((h, w), dtype=bool),
  }
  def step(frame, now, target_ok=True):
    changed = np.any(np.abs(frame[:,:,:3].astype(np.int16) - base[:,:,:3].astype(np.int16)) > 24, axis=2)
    diff = int(changed.sum())
    cols = np.where(changed.any(axis=0))[0]
    rows = np.where(changed.any(axis=1))[0]
    return mod.eval_target_match(active, frame, diff, cols, rows, target_ok, False, now)
  f1 = base.copy(); f1[5:15, 5:15, :3] = 200
  assert step(f1, 1110.0) is True
  assert step(f1.copy(), 1115.0) is False
  f2 = f1.copy(); f2[0, 0, :3] = 250
  assert step(f2, 1122.0) is False
  f3 = f2.copy(); f3[0:8, 0:2, :3] = 250
  assert step(f3, 1126.0) is False
  f_gone = base.copy(); f_gone[0, 0, :3] = 200
  assert step(f_gone, 1128.0, False) is False
  f_wobble = f1.copy(); f_wobble[0, 1, :3] = 250
  assert step(f_wobble, 1130.0, True) is False
  f4 = f1.copy(); f4[20:30, 20:30, :3] = 220
  assert step(f4, 1135.0) is True
  changes = active['changes']
  intervals = active['target_intervals']
except ModuleNotFoundError:
  active = {
    'roi': [0, 0, 40, 40], 'last': 'base', 'changes': [],
    'was_target_ok': False, 'threshold': 20, 'columns': 4, 'caret_columns': 2,
  }
  # 1. Intermediate matching crop at 1110ms -> emits once
  assert mod.record_target_match(active, 'f1', 100, 10, 10, 100, 10, 10, True, False, 1110.0) is True
  # 2. Identical held crop at 1115ms -> suppressed
  assert mod.record_target_match(active, 'f1', 100, 10, 10, 0, 0, 0, True, False, 1115.0) is False
  # 3. 1-pixel unrelated flicker at 1122ms -> suppressed (active['last'] stays 'f1')
  assert mod.record_target_match(active, 'f2', 101, 11, 11, 1, 1, 1, True, False, 1122.0) is False
  assert active['last'] == 'f1'
  # 4. Small 2-column sub-threshold change at 1126ms -> suppressed
  assert mod.record_target_match(active, 'f3', 116, 12, 12, 16, 2, 8, True, False, 1126.0) is False
  # 5. Interrupted match + 1-pixel tolerance wobble re-entry at 1130ms -> NO fake fresh paint emitted,
  #    and target_intervals records the discontinuity cleanly.
  assert mod.record_target_match(active, 'f_gone', 5, 1, 1, 100, 10, 10, False, False, 1128.0) is False
  assert mod.record_target_match(active, 'f_wobble', 101, 11, 11, 1, 1, 1, True, False, 1130.0) is False
  # 6. Distinct final paint (>=20px across >=4 columns) at 1135ms -> emitted!
  assert mod.record_target_match(active, 'f4', 200, 20, 20, 100, 10, 10, True, False, 1135.0) is True
  changes = active['changes']
  intervals = active['target_intervals']
print(json.dumps({'changes': changes, 'intervals': intervals}))
`;
  const out = execFileSync('python3', ['-c', script], { encoding: 'utf8' }).trim();
  const parsed = JSON.parse(out);
  const changes = parsed.changes;
  const intervals = parsed.intervals;
  assert.deepEqual(changes.map(c => c.at), [1110, 1135], 'live pixel-probe sampler must emit only initial intermediate crop and distinct final paint, rejecting 1px tolerance-crossing re-entry');
  assert.equal(intervals.length, 2, 'interrupted match must split target_intervals instead of bridging across the gap');
  assert.equal(
    selectPostLayoutResizeSample([{ at: 1110 }], 1000, { confirmed: true, confirmedAt: 1127, presentedAfterConfirmAt: 1128 }, { allowAlreadySettled: true, settledAtEnd: true, targetIntervals: intervals }),
    null,
    'interrupted match from pixel-probe.py must be rejected at presentedAfterConfirmAt inside the gap',
  );
  assert.equal(selectPostLayoutResizeSample(changes, 1000, { confirmed: true, confirmedAt: 1120 }), 135);
});

test('direct benchmark kernel setup seeds per-kernel state dir and strips inherited relay env overrides', () => {
  const kernelHome = '/tmp/bench-run/state/chariox-home';
  const daemonId = 'kernel-direct-abcdef123456';
  assert.equal(
    directKernelStateDir(kernelHome, daemonId),
    '/tmp/bench-run/state/chariox-home/kernels/kernel-direct-abcdef123456',
    'direct cloud-relay.json resolves beside default_durable_state_path under kernels/<daemon-id>',
  );
  assert.equal(
    buildDirectKernelConfigToml(directKernelStateDir(kernelHome, daemonId)),
    '[state]\npath = "/tmp/bench-run/state/chariox-home/kernels/kernel-direct-abcdef123456/state.db"\n',
    'config.toml points state.path into the per-kernel state dir so private_runtime_state_root() reads that dir',
  );

  const parentEnv = {
    PATH: '/usr/bin',
    CHARIOX_RELAY_URL: 'wss://other-relay.example.com',
    CHARIOX_RELAY_TOKEN: 'leaked-parent-token',
    CHARIOX_KERNEL_LOCAL_AUTH_TOKEN: 'inherited-host-token',
    CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE: '/etc/chariox/host-local.token',
    LD_LIBRARY_PATH: '/opt/lib',
  };
  const directEnv = buildBenchmarkKernelEnv(parentEnv, {
    stateDir: '/tmp/bench-run/state',
    kernelHome,
    logsDir: '/tmp/bench-run/logs',
    kernelPort: 39001,
    mcpPort: 39002,
    codexPort: 39003,
    opencodePort: 39004,
    useScopedDirect: true,
    directDaemonId: daemonId,
    relayPort: 39005,
    relayToken: 'ignored-static-token',
    runIndex: 1,
    chromePath: '/usr/lib/chromium/chromium',
    gpu: false,
    openh264Path: '/usr/lib/libopenh264.so.8',
  });
  assert.equal('CHARIOX_RELAY_URL' in directEnv, false, 'direct arm deletes inherited CHARIOX_RELAY_URL');
  assert.equal('CHARIOX_RELAY_TOKEN' in directEnv, false, 'direct arm deletes inherited CHARIOX_RELAY_TOKEN');
  assert.equal('CHARIOX_KERNEL_LOCAL_AUTH_TOKEN' in directEnv, false, 'direct arm strips inherited CHARIOX_KERNEL_LOCAL_AUTH_TOKEN');
  assert.equal('CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE' in directEnv, false, 'direct arm strips inherited CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE');
  assert.equal(directEnv.CHARIOX_DAEMON_ID, daemonId);
  assert.equal(directEnv.CHARIOX_HOME, kernelHome);

  const relayEnv = buildBenchmarkKernelEnv(parentEnv, {
    stateDir: '/tmp/bench-run/state',
    kernelHome,
    logsDir: '/tmp/bench-run/logs',
    kernelPort: 39001,
    mcpPort: 39002,
    codexPort: 39003,
    opencodePort: 39004,
    useScopedDirect: false,
    relayPort: 39005,
    relayToken: 'static-bench-token',
    runIndex: 1,
  });
  assert.equal(relayEnv.CHARIOX_RELAY_URL, 'ws://127.0.0.1:39005');
  assert.equal(relayEnv.CHARIOX_RELAY_TOKEN, 'static-bench-token');
  assert.equal('CHARIOX_KERNEL_LOCAL_AUTH_TOKEN' in relayEnv, false, 'relay arm strips inherited host-auth token');
  assert.equal('CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE' in relayEnv, false, 'relay arm strips inherited host-auth token file');

  const cleaned = buildChildEnv({ A: '1', B: '2' }, { A: undefined, C: '3' });
  assert.equal('A' in cleaned, false);
  assert.equal(cleaned.B, '2');
  assert.equal(cleaned.C, '3');
});

test('waitForDirectKernelRelayRegistration checks live kernel IPC state independently of reused logs or warn log level', async () => {
  const { createHash } = await import('node:crypto');
  const http = await import('node:http');
  const { mkdtempSync, mkdirSync, writeFileSync, rmSync } = await import('node:fs');
  const { tmpdir } = await import('node:os');
  const path = await import('node:path');

  const root = mkdtempSync(path.join(tmpdir(), 'chariox-direct-ready-'));
  const logsDir = path.join(root, 'logs');
  mkdirSync(logsDir, { recursive: true });
  // Seed a stale log from a prior run in a reused directory AND verify CHARIOX_LOG_LEVEL=warn does not affect IPC readiness.
  writeFileSync(path.join(logsDir, '0000-old-daemon.ndjson'), '{"cloud_profile_present":true,"message":"relay registration accepted"}\n');

  let connected = false;
  let seenAuth = null;
  let seenRequests = 0;
  const server = http.createServer();
  server.on('upgrade', (req, socket) => {
    seenAuth = req.headers.authorization ?? null;
    const accept = createHash('sha1').update(`${req.headers['sec-websocket-key']}258EAFA5-E914-47DA-95CA-C5AB0DC85B11`).digest('base64');
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\n'
      + 'Upgrade: websocket\r\n'
      + 'Connection: Upgrade\r\n'
      + `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
    );
    const sendText = text => {
      const payload = Buffer.from(text, 'utf8');
      const header = payload.length < 126
        ? Buffer.from([0x81, payload.length])
        : Buffer.from([0x81, 126, (payload.length >> 8) & 0xff, payload.length & 0xff]);
      socket.write(Buffer.concat([header, payload]));
    };
    let buf = Buffer.alloc(0);
    socket.on('data', chunk => {
      buf = Buffer.concat([buf, chunk]);
      while (buf.length >= 6) {
        let len = buf[1] & 0x7f;
        let pos = 2;
        if (len === 126) { if (buf.length < 8) break; len = buf.readUInt16BE(2); pos = 4; }
        if (buf.length < pos + 4 + len) break;
        const mask = buf.subarray(pos, pos + 4);
        const data = Buffer.alloc(len);
        for (let i = 0; i < len; i++) data[i] = buf[pos + 4 + i] ^ mask[i & 3];
        buf = buf.subarray(pos + 4 + len);
        const frame = JSON.parse(data.toString('utf8'));
        seenRequests++;
        if ('RelayStatus' in frame.request) {
          sendText(JSON.stringify({
            request_id: frame.request_id,
            response: { RelayStatus: { status: { connected, daemon_id: 'kernel-direct-live', relay_url: 'ws://127.0.0.1:45555', registration_refused: null } } },
          }));
        } else if ('CloudRelayStatus' in frame.request) {
          sendText(JSON.stringify({
            request_id: frame.request_id,
            response: { CloudRelayStatus: { profile: { kernel_id: 'kernel-direct-live' } } },
          }));
        }
      }
    });
  });

  try {
    await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
    const port = server.address().port;
    const authDir = path.join(root, 'state', 'kernel-local-auth');
    mkdirSync(authDir, { recursive: true });
    writeFileSync(path.join(authDir, `${port}.token`), 'test-local-auth-token\n');

    // First poll sees connected=false (must ignore stale old log in reused dir!), then flips to true.
    setTimeout(() => { connected = true; }, 60);
    const res = await waitForDirectKernelRelayRegistration({
      kernelPort: port,
      kernelHome: root,
      expectedDaemonId: 'kernel-direct-live',
      expectedRelayUrl: 'ws://127.0.0.1:45555',
      timeoutMs: 3000,
      pollIntervalMs: 25,
      queryState: queryLocalKernelRelayState,
    });
    assert.equal(seenAuth, 'Bearer test-local-auth-token');
    assert.ok(seenRequests >= 4, 'waited past initial disconnected state instead of trusting stale logs');
    assert.equal(res.relayStatus.connected, true);
    assert.equal(res.cloudProfile.kernel_id, 'kernel-direct-live');

    // Refused registration fails immediately without waiting for timeout.
    await assert.rejects(
      waitForDirectKernelRelayRegistration({
        kernelPort: port,
        kernelHome: root,
        expectedDaemonId: 'kernel-direct-live',
        expectedRelayUrl: 'ws://127.0.0.1:45555',
        timeoutMs: 3000,
        pollIntervalMs: 25,
        queryState: async () => ({
          relayStatus: { connected: false, daemon_id: 'kernel-direct-live', relay_url: 'ws://127.0.0.1:45555', registration_refused: { reason: 'invalid_token' } },
          cloudProfile: { kernel_id: 'kernel-direct-live' },
        }),
      }),
      /registration refused: invalid_token/,
    );
  } finally {
    server.close();
    rmSync(root, { recursive: true, force: true });
  }
});

test('prepareBenchmarkKernelHome resets direct state config before a subsequent relay run in the same evidence dir', async () => {
  const { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } = await import('node:fs');
  const os = await import('node:os');
  const path = await import('node:path');
  const stateDir = mkdtempSync(path.join(os.tmpdir(), 'cx-kernel-home-reuse-'));
  try {
    const direct = await prepareBenchmarkKernelHome(stateDir, {
      useScopedDirect: true,
      directDaemonId: 'kernel-direct-first',
    });
    assert.equal(direct.kernelHome, path.join(stateDir, 'chariox-home'));
    assert.equal(direct.kernelStateDir, path.join(stateDir, 'chariox-home', 'kernels', 'kernel-direct-first'));
    const configPath = path.join(direct.kernelHome, 'config.toml');
    assert.equal(
      readFileSync(configPath, 'utf8'),
      buildDirectKernelConfigToml(direct.kernelStateDir),
      'direct run writes state.path pointing at its per-kernel state directory',
    );
    const cloudRelayPath = path.join(direct.kernelStateDir, 'cloud-relay.json');
    writeFileSync(cloudRelayPath, JSON.stringify({ kernel_id: 'kernel-direct-first' }));
    assert.equal(existsSync(cloudRelayPath), true);

    const relay = await prepareBenchmarkKernelHome(stateDir, { useScopedDirect: false });
    assert.equal(relay.kernelHome, direct.kernelHome);
    assert.equal(relay.kernelStateDir, null);
    assert.equal(existsSync(configPath), false, 'subsequent relay run in same evidence dir must not inherit direct config.toml');
    assert.equal(existsSync(cloudRelayPath), false, 'subsequent relay run must not inherit prior direct kernel cloud-relay.json');
  } finally {
    rmSync(stateDir, { recursive: true, force: true });
  }
});
