import assert from "node:assert/strict"
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import path from "node:path"
import test from "node:test"

import { createProcessLogger } from "./logging.js"

test("createProcessLogger closes the opened log file descriptor instead of leaking it", () => {
  const previousLogDir = process.env.CHARIOX_LOG_DIR
  const previousLevel = process.env.CHARIOX_LOG_LEVEL
  const dir = mkdtempSync(path.join(tmpdir(), "chariox-server-logging-test-"))
  process.env.CHARIOX_LOG_DIR = dir
  process.env.CHARIOX_LOG_LEVEL = "info"
  try {
    const fdDir = existsSync("/proc/self/fd") ? "/proc/self/fd" : existsSync("/dev/fd") ? "/dev/fd" : null
    const before = fdDir ? readdirSync(fdDir).length : 0
    for (let i = 0; i < 8; i += 1) {
      createProcessLogger(`test-${i}`, "logging-test")
    }
    if (fdDir) {
      const after = readdirSync(fdDir).length
      assert.ok(after - before <= 1, `expected no leaked file descriptors across 8 loggers (delta=${after - before})`)
    }
    const files = readdirSync(dir).filter((entry) => entry.endsWith(".ndjson"))
    assert.equal(files.length, 8)
    const firstFile = files[0]
    assert.ok(firstFile)
    const firstRecord = JSON.parse(readFileSync(path.join(dir, firstFile), "utf8").trim()) as { message?: string }
    assert.equal(firstRecord.message, "initialized process logger")
  } finally {
    if (previousLogDir === undefined) delete process.env.CHARIOX_LOG_DIR
    else process.env.CHARIOX_LOG_DIR = previousLogDir
    if (previousLevel === undefined) delete process.env.CHARIOX_LOG_LEVEL
    else process.env.CHARIOX_LOG_LEVEL = previousLevel
    rmSync(dir, { recursive: true, force: true })
  }
})
