import assert from "node:assert/strict"
import test from "node:test"
import {
  evaluateDeleteChildCell,
  evaluateRestartCell,
  extractDirMarker,
} from "./remote-subagent-acceptance.mjs"

test("#1881-3 cell 8b rejects pre-reconnect completion or changed worker directory and passes on fresh prompt in original dir", () => {
  const origDir = "/root/.chariox/dev/lane/ao-1/b/work"
  assert.equal(extractDirMarker([{ payload: { public_answer: `W1READY W1DIR=${origDir}` } }], "W1DIR"), origDir)

  // Only interruptedEnd with no post-reconnect fresh prompt -> MUST FAIL.
  assert.equal(evaluateRestartCell({
    interruptedEnd: [{ payload: { outcome: "interrupted" } }],
    postEnd: undefined,
    freshMarker: "RECONNECTED-abc",
    originalWorkerDir: origDir,
    postNode: { state: "idle" },
  }), false)

  // Interrupted turn falsely reported RESTARTED (pre-reconnect completion) -> MUST FAIL.
  assert.equal(evaluateRestartCell({
    interruptedEnd: [{ payload: { public_answer: "RESTARTED" } }],
    postEnd: [{ payload: { public_answer: `RECONNECTED-abc POSTDIR=${origDir}` } }],
    freshMarker: "RECONNECTED-abc",
    originalWorkerDir: origDir,
    postNode: { state: "idle" },
  }), false)

  // Fresh prompt ran in a different directory -> MUST FAIL.
  assert.equal(evaluateRestartCell({
    interruptedEnd: [{ payload: { outcome: "interrupted" } }],
    postEnd: [{ payload: { public_answer: "RECONNECTED-abc POSTDIR=/tmp/other-dir" } }],
    freshMarker: "RECONNECTED-abc",
    originalWorkerDir: origDir,
    postNode: { state: "idle" },
  }), false)

  // Fresh prompt returned fresh marker and exact original worker directory -> PASS.
  assert.equal(evaluateRestartCell({
    interruptedEnd: [{ payload: { outcome: "interrupted" } }],
    postEnd: [{ payload: { public_answer: `RECONNECTED-abc POSTDIR=${origDir}` } }],
    freshMarker: "RECONNECTED-abc",
    originalWorkerDir: origDir,
    postNode: { state: "idle" },
  }), true)
})

test("#1881-4 cell 10a requires w1's own worker command active before delete and gone after delete", () => {
  // w1 had no confirmed worker process before delete -> MUST FAIL.
  assert.equal(evaluateDeleteChildCell({
    w1RunningBeforeDelete: [],
    w1NodeAfterDelete: undefined,
    w1ProcessesAfterDelete: [],
    w2ProcessesAfterDelete: [{ pid: 200, cmd: "sleep 900" }],
  }), false)

  // w1 removed from home tree but its own worker process still runs -> MUST FAIL.
  assert.equal(evaluateDeleteChildCell({
    w1RunningBeforeDelete: [{ pid: 100, cmd: "sleep 899" }],
    w1NodeAfterDelete: undefined,
    w1ProcessesAfterDelete: [{ pid: 100, cmd: "sleep 899" }],
    w2ProcessesAfterDelete: [{ pid: 200, cmd: "sleep 900" }],
  }), false)

  // w1 confirmed active before delete, gone from home tree and exited on worker while w2 stays -> PASS.
  assert.equal(evaluateDeleteChildCell({
    w1RunningBeforeDelete: [{ pid: 100, cmd: "sleep 899" }],
    w1NodeAfterDelete: undefined,
    w1ProcessesAfterDelete: [],
    w2ProcessesAfterDelete: [{ pid: 200, cmd: "sleep 900" }],
  }), true)
})
