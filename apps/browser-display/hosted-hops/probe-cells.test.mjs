import test from 'node:test';
import assert from 'node:assert/strict';
import { compareCell, CELL_SPECS } from './probe-cells.mjs';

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
