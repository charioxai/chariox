import assert from "node:assert/strict"
import test from "node:test"

import {
  sessionChromeProjection,
  sessionFooterHint,
} from "./shell-session-footer.js"

test("session footer hint reflects errors, active prompts, queues, and fallback status", () => {
  assert.equal(sessionFooterHint({
    fatalError: null,
    activePromptId: "prompt-1",
    queueDepth: 2,
    statusLine: "Connected.",
  }), "Processing prompt-1; 2 queued.")
  assert.equal(sessionFooterHint({
    fatalError: null,
    activePromptId: "prompt-1",
    queueDepth: 0,
    statusLine: "Connected.",
  }), "Processing prompt-1.")
  assert.equal(sessionFooterHint({
    fatalError: null,
    activePromptId: null,
    queueDepth: 1,
    statusLine: "Connected.",
  }), "1 queued prompt.")
  assert.equal(sessionFooterHint({
    fatalError: "boom",
    activePromptId: "prompt-1",
    queueDepth: 0,
    statusLine: "Connected.",
  }), "boom")
  assert.equal(sessionFooterHint({
    fatalError: null,
    activePromptId: null,
    queueDepth: 0,
    statusLine: "Connected.",
  }), "Connected.")
})

test("session chrome projection derives status mode and footer hint together", () => {
  assert.deepEqual(sessionChromeProjection({
    daemonDisconnected: false,
    working: false,
    hasActiveTurnWork: true,
    submitting: false,
    queueDepth: 2,
    fatalError: null,
    activePromptId: "prompt-1",
    statusLine: "Connected.",
  }), {
    sessionStatusMode: "working",
    footerHint: "Processing prompt-1; 2 queued.",
  })
  assert.deepEqual(sessionChromeProjection({
    daemonDisconnected: true,
    working: true,
    hasActiveTurnWork: true,
    submitting: true,
    queueDepth: 1,
    fatalError: "boom",
    activePromptId: "prompt-1",
    statusLine: "Connected.",
  }), {
    sessionStatusMode: "disconnected",
    footerHint: "boom",
  })
  assert.deepEqual(sessionChromeProjection({
    daemonDisconnected: false,
    working: false,
    hasActiveTurnWork: false,
    submitting: false,
    queueDepth: 1,
    fatalError: null,
    activePromptId: null,
    statusLine: "Connected.",
  }), {
    sessionStatusMode: "idle",
    footerHint: "1 queued prompt.",
  })
  assert.deepEqual(sessionChromeProjection({
    daemonDisconnected: false,
    working: false,
    hasActiveTurnWork: false,
    submitting: false,
    queueDepth: 0,
    fatalError: null,
    activePromptId: null,
    statusLine: "Connected.",
  }), {
    sessionStatusMode: "idle",
    footerHint: "Connected.",
  })
})
