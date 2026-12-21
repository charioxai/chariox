// Row 1449: verify DesktopSource.close() shares in-flight teardown across concurrent callers,
// tolerates ESRCH when killing a child that already exited, and snapshots publish listeners.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { DesktopSource } from './kernel-desktop-source.mjs';

test('Row 1449: DesktopSource.close() single-flights concurrent callers, ignores ESRCH on kill, and blocks post-close subscribe', async () => {
  const source = new DesktopSource(
    { width: 1280, height: 800, environment: {}, isCurrent: () => true },
    { unknown: false, values: [] },
    { native: null },
  );
  // Fake child that exits after 60 ms on stdin.end().
  const child = new EventEmitter();
  child.pid = 424242;
  child.exitCode = null;
  child.signalCode = null;
  let childSettled = false;
  child.stdin = {
    end() {
      setTimeout(() => {
        child.exitCode = 0;
        childSettled = true;
        child.emit('exit', 0);
      }, 60);
    },
  };
  child.kill = () => { throw Object.assign(new Error('No such process'), { code: 'ESRCH' }); };
  source.child = child;

  // Two concurrent close() callers MUST both wait until childSettled is true!
  let secondSettledBeforeChild = false;
  const firstClose = source.close();
  const secondClose = source.close().then(() => {
    if (!childSettled) secondSettledBeforeChild = true;
  });
  await Promise.all([firstClose, secondClose]);
  assert.equal(secondSettledBeforeChild, false, 'concurrent close() must await in-flight child/pool teardown');

  // Post-close subscribe must not retain listeners.
  const off = source.subscribe(() => {});
  assert.equal(source.listeners.size, 0, 'subscribe() after close() must not add listener');
  off();
});

test('Row 1449: DesktopSource.publish() snapshots listener set so re-entrant subscribe does not fire in same pass', () => {
  const source = new DesktopSource(
    { width: 1280, height: 800, environment: {}, isCurrent: () => true },
    { unknown: false, values: [] },
    { native: null },
  );
  const seen = [];
  let offInner = null;
  const offOuter = source.subscribe(() => {
    seen.push('outer');
    if (!offInner) offInner = source.subscribe(() => seen.push('inner'));
  });
  source.publish({ raw: { release() {} } });
  assert.deepEqual(seen, ['outer'], 're-entrant subscribe during publish must not fire in the same pass');
  offOuter();
  offInner?.();
});
