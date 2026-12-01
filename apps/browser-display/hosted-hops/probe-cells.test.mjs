import test from 'node:test';
import assert from 'node:assert/strict';
import { compareCell, CELL_SPECS, classifyCharioxCarrier, evaluateResizeSample, resolveTrialPlan } from './probe-cells.mjs';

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

  // Per-cell carrier switch invalidates the affected cell even when whole-run totals favor direct.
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
      C5c_tab_close: { relayWsDown: 8000, relayWsUp: 200, directWsDown: 0, directWsUp: 0, rtcDown: 100_000, rtcUp: 5000 },
    },
  }, { kernelPort: 5555, relayOrigin: 'https://127.0.0.1:4444', expectedCarrier: 'direct' });
  assert.equal(perCellSwitch.carrier, 'mixed');
  assert.equal(perCellSwitch.carrier_switch, true);
  assert.deepEqual(perCellSwitch.cell_carrier_switches, ['C5c_tab_close']);

  const invalidatedCell = compareCell(tabClose, [[100, 110, 120]], [[350, 360, 390]], {
    expectedRuns: 1,
    minPairedRuns: 1,
    expectedTrialsPerRun: 3,
    charioxRuns: [{ exitCode: 0, status: 'OK', carrier: 'direct', cellCarrierSwitches: ['C5c_tab_close'] }],
    selkiesRuns: [{ exitCode: 0, status: 'OK' }],
    expectedCarrier: 'direct',
  });
  assert.equal(invalidatedCell.status, 'INCOMPLETE');
  assert.match(invalidatedCell.incomplete_reasons.join(','), /cell_carrier_switch=C5c_tab_close/);
});

test('evaluateResizeSample rejects local paint changes that fire before remote reflow completes', () => {
  assert.equal(evaluateResizeSample({ latency_ms: 25 }, { confirmed: true, ms: 420 }), null);
  assert.equal(evaluateResizeSample({ latency_ms: 410 }, { confirmed: false, ms: null }), null);
  assert.equal(evaluateResizeSample({ latency_ms: null }, { confirmed: true, ms: 420 }), null);
  assert.equal(evaluateResizeSample({ latency_ms: 460 }, { confirmed: true, ms: 420 }), 460);
  assert.equal(evaluateResizeSample({ latency_ms: 395 }, { confirmed: true, ms: 420 }), 420);
});
