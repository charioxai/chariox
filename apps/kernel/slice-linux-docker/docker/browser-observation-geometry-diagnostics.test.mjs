import assert from 'node:assert/strict';
import test from 'node:test';
import { locateBrowserRegions } from './browser-observation-regions.mjs';
import { withWindowGeometry } from './kernel-browser-window-geometry.mjs';
import { publicProviderRun, publicRuntimeResponse } from './public-runtime-diagnostics.mjs';

test('locateBrowserRegions rejects invalid capture density and malformed desktop window bounds', async () => {
  const browser = {
    async listPages() { return []; },
    async resolvePageTarget() { throw new Error('should not resolve on invalid contentScale'); },
  };
  await assert.rejects(
    locateBrowserRegions([], browser, [], { contentTarget: 't1', contentScale: Number.NaN }),
    /invalid capture density/,
  );
  await assert.rejects(
    locateBrowserRegions([], browser, [], { contentTarget: 't1', contentScale: 0 }),
    /invalid capture density/,
  );
});

test('withWindowGeometry serializes concurrent operations and continues cleanly after rejection', async () => {
  const connection = {};
  const order = [];
  const first = withWindowGeometry(connection, async () => {
    order.push('start-1');
    await new Promise((r) => setTimeout(r, 15));
    order.push('fail-1');
    throw new Error('boom');
  });
  const second = withWindowGeometry(connection, async () => {
    order.push('run-2');
    return 'ok-2';
  });
  await assert.rejects(first, /boom/);
  assert.equal(await second, 'ok-2');
  assert.deepEqual(order, ['start-1', 'fail-1', 'run-2']);
});

test('publicRuntimeResponse and publicProviderRun reject array and prototype-inherited fields', () => {
  const inherited = Object.create({
    id: 'run-proto',
    state: 'Running',
    runtime_mcp_server_url: 'http://127.0.0.1:1',
    runtime_mcp_auth_token: 'tok',
  });
  assert.deepEqual(publicProviderRun(inherited), {
    id: null,
    state: null,
    runtime_mcp_bound: false,
  });
  assert.deepEqual(publicProviderRun(['run-1']), {
    id: null,
    state: null,
    runtime_mcp_bound: false,
  });
  const wrapped = Object.create({ ProviderRun: { id: 'run-1', state: 'Running' } });
  assert.deepEqual(publicRuntimeResponse(wrapped), {
    variant: 'unknown',
    provider_run: { id: null, state: null, runtime_mcp_bound: false },
  });
});
