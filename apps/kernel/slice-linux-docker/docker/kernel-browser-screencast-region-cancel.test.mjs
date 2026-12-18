import test from 'node:test';
import assert from 'node:assert/strict';
import { subscribeScreencastRegion, ScreencastRegionCapture } from './kernel-browser-screencast-region.mjs';

test('row 1218: subscribeScreencastRegion closes DirectVideoCapture when cancelled during candidate.start()', async () => {
  const controller = new AbortController();
  let stopped = false, removedBinding = false, unsubscribed = false, leaseClosed = false;
  const directConn = {
    subscribe: () => () => { unsubscribed = true; },
    async send(method, params) {
      if (method === 'Runtime.evaluate' && params.expression.includes('installDirectVideoController')) {
        controller.abort();
        return { result: { value: { ok: true, tag: 'video', acceleration: 'prefer-hardware' } } };
      }
      if (method === 'Runtime.evaluate' && params.expression.includes('.stop()')) { stopped = true; return {}; }
      if (method === 'Runtime.removeBinding') { removedBinding = true; return {}; }
      return {};
    },
  };
  const policy = { unknown: false, values: [], targets: [] };
  const host = {
    generation: 2,
    protection: policy,
    scales: new Map([['t', 2]]),
    timing: () => {},
    displayTarget: async () => ({ tab_id: 't', document_id: 'doc', target_id: 'target-1' }),
    screencastFor: async () => { throw Error('cancelled direct video must not open screencast'); },
    mirror: {
      v2: {
        regions: {
          resolve: async () => ({
            tab_id: 't',
            document_id: 'doc',
            binding_id: 'b1',
            sequence: 1,
            device_scale_factor: 2,
            rect: { x: 16, y: 68, width: 818, height: 460 },
            element_offset: { x: 0, y: 0 },
            isCurrent: async () => true,
            close: async () => { leaseClosed = true; },
            directElement: () => ({
              connection: directConn,
              sessionId: 's-dv-cancel',
              executionContextId: 103,
              worldRef: '__world',
              regionId: 'n1',
            }),
          }),
        },
      },
    },
  };
  const command = {
    tab_id: 't',
    generation: 2,
    bitrate: 4_000_000,
    codecs: ['avc1.420033'],
    target: { kind: 'region', mirror_subscription_id: 'm1', document_id: 'doc', sequence: 1, region_id: 'n1' },
  };
  await assert.rejects(
    () => subscribeScreencastRegion(host, command, 'terminal:a', controller.signal, { Screencast: ScreencastRegionCapture }),
    /cancel|abort/i,
  );
  assert.equal(host.directVideoRegions?.size ?? 0, 0, 'cancelled DirectVideoCapture must unregister from host.directVideoRegions');
  assert.equal(stopped, true, 'cancelled DirectVideoCapture must stop the in-page encoder');
  assert.equal(removedBinding, true, 'cancelled DirectVideoCapture must remove its CDP binding');
  assert.equal(unsubscribed, true, 'cancelled DirectVideoCapture must unsubscribe its CDP listener');
  assert.equal(leaseClosed, true, 'cancelled subscription must close its region lease');
});
