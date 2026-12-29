// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1449: verify subscribeScreencastRegion registers/unregisters with host.cpuGovernor,
// skips warming a spare PortableEncoder during host shutdown or stale generation, and
// KernelBrowserHost.stopNow() closes spareRegionEncoder and regionScreencasts cleanly.
import test from 'node:test';
import assert from 'node:assert/strict';
import { DisplayCpuGovernor } from './kernel-browser-cpu-governor.mjs';
import { KernelBrowserHost } from './kernel-browser-host.mjs';
import { subscribeScreencastRegion } from './kernel-browser-screencast-region.mjs';

function makeHostFixture() {
  const gov = new DisplayCpuGovernor();
  const policy = { unknown: false, values: [], targets: [] };
  const displays = new Map();
  let spareClosed = 0;
  const fakeEncoder = {
    unavailable: false,
    async warm() {},
    async close() { spareClosed++; },
  };
  const lease = {
    tab_id: 'tab-1',
    document_id: 'doc-1',
    binding_id: 'bind-1',
    sequence: 1,
    device_scale_factor: 1,
    rect: { x: 0, y: 0, width: 320, height: 180 },
    element_offset: { x: 0, y: 0 },
    isCurrent: async () => true,
    attachDisplay(stream) { displays.set(stream.subscription_id, stream); },
    close: async () => {},
  };
  const host = {
    generation: 3,
    protection: policy,
    cpuGovernor: gov,
    displays,
    scales: new Map([['tab-1', 1]]),
    spareRegionEncoder: { encoder: fakeEncoder, timer: setTimeout(() => {}, 60_000) },
    mirror: { v2: { regions: { resolve: async () => lease } } },
    displayTarget: async () => ({ tab_id: 'tab-1', target_id: 'target-1', document_id: 'doc-1' }),
    screencastFor: async () => ({
      source: { closed: false, fenced: false, subscribe: () => () => {}, sample: () => null },
      ready: Promise.resolve({}),
      release: async () => {},
    }),
    armDisplayExpiry: () => {},
    timing: () => {},
  };
  class FakeScreencast {
    constructor({ rect, scale }) {
      this.region = { css_width: rect.width / scale, css_height: rect.height / scale };
    }
    async start() { return this; }
    valid() { return true; }
    async close() {}
  }
  return { host, gov, displays, FakeScreencast, get spareClosed() { return spareClosed; } };
}

test('Row 1449: subscribeScreencastRegion tracks focus in host.cpuGovernor and unregisters on close without warming spare when stopping', async () => {
  const f = makeHostFixture();
  const prevDirect = process.env.CHARIOX_BROWSER_DIRECT_VIDEO;
  process.env.CHARIOX_BROWSER_DIRECT_VIDEO = '0';
  try {
    const result = await subscribeScreencastRegion(
      f.host,
      {
        op: 'display_subscribe',
        tab_id: 'tab-1',
        generation: 3,
        codecs: ['avc1.420033'],
        bitrate: 2_000_000,
        focused: false,
        target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc-1', sequence: 1, region_id: 'r1' },
      },
      'owner',
      undefined,
      { Screencast: f.FakeScreencast },
    );

    const stream = f.displays.get(result.subscription_id);
    assert.ok(stream);
    assert.equal(stream.viewFocused, false, 'screencast region stream must record command.focused');
    assert.equal(f.gov.streams.has(result.subscription_id), true, 'screencast region must register with host.cpuGovernor');
    assert.equal(f.gov.streams.get(result.subscription_id)?.focused, false);

    // Closing while host is stopping must unregister from cpuGovernor and must NOT warm a new spare PortableEncoder.
    f.host.stopping = true;
    await stream.close();
    assert.equal(f.gov.streams.has(result.subscription_id), false, 'closing screencast region must unregister from cpuGovernor');
    assert.equal(f.host.spareRegionEncoder, null, 'closing while host.stopping must not spawn a new spare PortableEncoder');
  } finally {
    if (prevDirect === undefined) delete process.env.CHARIOX_BROWSER_DIRECT_VIDEO;
    else process.env.CHARIOX_BROWSER_DIRECT_VIDEO = prevDirect;
    if (f.host.spareRegionEncoder) {
      clearTimeout(f.host.spareRegionEncoder.timer);
      await f.host.spareRegionEncoder.encoder.close().catch(() => {});
      f.host.spareRegionEncoder = null;
    }
  }
});

test('Row 1449: KernelBrowserHost.stopNow() closes spareRegionEncoder and regionScreencasts cleanly', async () => {
  const host = Object.create(KernelBrowserHost.prototype);
  let spareClosed = 0;
  let screencastClosed = 0;
  const spareTimer = setTimeout(() => {}, 60_000);
  spareTimer.unref?.();
  Object.assign(host, {
    stopped: false,
    generation: 2,
    browser: null,
    chromium: { child: null, desktop: null, stop: async () => {} },
    displays: new Map(),
    displayTeardowns: new Set(),
    displayTeardownErrors: [],
    displayDocuments: new Map(),
    compositors: new Map(),
    regionScreencasts: new Map([['tab-1', { source: { async close() { screencastClosed++; } } }]]),
    spareRegionEncoder: { encoder: { async close() { spareClosed++; } }, timer: spareTimer },
    tabs: new Map(),
    scales: new Map(),
    pausedMedia: new Map(),
    sampleLanes: new Map(),
    busyInputs: { retireAll() {} },
    desktopDisplay: { async close() {} },
    stateSignal: { notify() {} },
    nativeAccessibility: { clear() {} },
    popupEvidence: { clear() {} },
    nativeComputer: { async close() {} },
    mirror: { clear() {} },
    audio: { async retireAll() {} },
    sound: { lost() {} },
    downloads: { async close() {} },
    timing: Object.assign(() => {}, { flush() {} }),
    lastStartedAtMs: null,
    lastCrashAtMs: null,
    rapidCrashes: 0,
    pendingCrashExit: null,
  });

  try {
    await host.stopNow();
    assert.equal(spareClosed, 1, 'stopNow() must close spareRegionEncoder');
    assert.equal(host.spareRegionEncoder, null);
    assert.equal(screencastClosed, 1, 'stopNow() must close regionScreencasts');
    assert.equal(host.regionScreencasts.size, 0);
    assert.equal(host.stopping, false);
  } finally {
    clearTimeout(spareTimer);
  }
});
