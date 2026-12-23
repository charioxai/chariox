import assert from "node:assert/strict"
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import path from "node:path"
import test from "node:test"

import {
  createProcessLogger,
  defaultLogDir,
  formatLogRecord,
  readAllLogRecords,
  readLogTail,
  seedLogOffsets,
  type LogRecord,
} from "./logging.js"

function writeRecords(logDir: string, fileName: string, records: LogRecord[]) {
  mkdirSync(logDir, { recursive: true })
  const filePath = path.join(logDir, fileName)
  writeFileSync(
    filePath,
    records.map((record) => JSON.stringify(record)).join("\n") + "\n",
    "utf8",
  )
  return filePath
}

test("defaultLogDir uses machine-local storage instead of the current workspace", () => {
  const previousLogDir = process.env.CHARIOX_LOG_DIR
  const previousHome = process.env.CHARIOX_HOME
  const charioxHome = mkdtempSync(path.join(tmpdir(), "chariox-cli-home-"))
  try {
    delete process.env.CHARIOX_LOG_DIR
    process.env.CHARIOX_HOME = charioxHome
    assert.equal(defaultLogDir(), path.join(charioxHome, "logs"))
    assert.notEqual(defaultLogDir(), path.join(process.cwd(), ".chariox", "logs"))
  } finally {
    if (previousLogDir === undefined) delete process.env.CHARIOX_LOG_DIR
    else process.env.CHARIOX_LOG_DIR = previousLogDir
    if (previousHome === undefined) delete process.env.CHARIOX_HOME
    else process.env.CHARIOX_HOME = previousHome
    rmSync(charioxHome, { recursive: true, force: true })
  }
})

test("readAllLogRecords sorts NDJSON records across files", () => {
  const logDir = mkdtempSync(path.join(tmpdir(), "chariox-cli-logs-"))
  try {
    writeRecords(logDir, "b.ndjson", [
      {
        timestamp_ms: 200,
        level: "info",
        process_kind: "cli",
        pid: 1,
        component: "cli.app",
        message: "second",
      },
    ])
    writeRecords(logDir, "a.ndjson", [
      {
        timestamp_ms: 100,
        level: "info",
        process_kind: "daemon",
        pid: 2,
        component: "daemon.ipc",
        message: "first",
      },
    ])

    const records = readAllLogRecords(logDir)
    assert.deepEqual(records.map((record) => record.message), ["first", "second"])
  } finally {
    rmSync(logDir, { recursive: true, force: true })
  }
})

test("seedLogOffsets and readLogTail only return appended records", () => {
  const logDir = mkdtempSync(path.join(tmpdir(), "chariox-cli-tail-"))
  try {
    const filePath = writeRecords(logDir, "daemon.ndjson", [
      {
        timestamp_ms: 100,
        level: "info",
        process_kind: "daemon",
        pid: 2,
        component: "daemon.main",
        message: "initial",
      },
    ])

    const offsets = seedLogOffsets(logDir)
    writeFileSync(
      filePath,
      [
        JSON.stringify({
          timestamp_ms: 100,
          level: "info",
          process_kind: "daemon",
          pid: 2,
          component: "daemon.main",
          message: "initial",
        }),
        JSON.stringify({
          timestamp_ms: 200,
          level: "warn",
          process_kind: "daemon",
          pid: 2,
          component: "daemon.main",
          message: "appended",
          session_id: "session-1",
        }),
      ].join("\n") + "\n",
      "utf8",
    )

    const tail = readLogTail(logDir, offsets)
    assert.equal(tail.length, 1)
    assert.equal(tail[0]?.message, "appended")
    assert.match(formatLogRecord(tail[0]!), /session=session-1/)
  } finally {
    rmSync(logDir, { recursive: true, force: true })
  }
})

test("logging guards non-finite timestamps, non-object NDJSON lines, negative tail offsets, and path traversal processKind", () => {
  assert.match(
    formatLogRecord({
      timestamp_ms: Number.NaN,
      level: "warn",
      process_kind: "cli",
      pid: 1,
      component: "test",
      message: "bad-ts",
    }),
    /^\[invalid-time\] WARN cli test bad-ts$/,
  )

  const logDir = mkdtempSync(path.join(tmpdir(), "chariox-cli-log-guards-"))
  try {
    const filePath = path.join(logDir, "mixed.ndjson")
    writeFileSync(
      filePath,
      [
        "null",
        "123",
        "[1,2]",
        JSON.stringify({ timestamp_ms: Number.NaN, level: "info", process_kind: "cli", pid: 1, component: "c", message: "nan" }),
        JSON.stringify({ timestamp_ms: 50, level: "info", process_kind: "cli", pid: 1, component: "c", message: "ok" }),
      ].join("\n") + "\n",
      "utf8",
    )
    const all = readAllLogRecords(logDir)
    assert.deepEqual(all.map((r) => r.message), ["ok", "nan"])

    const offsets = new Map<string, number>([[filePath, -10]])
    const tail = readLogTail(logDir, offsets)
    assert.deepEqual(tail.map((r) => r.message), ["ok", "nan"])

    const prevLogDir = process.env.CHARIOX_LOG_DIR
    const prevLevel = process.env.CHARIOX_LOG_LEVEL
    try {
      process.env.CHARIOX_LOG_DIR = logDir
      process.env.CHARIOX_LOG_LEVEL = "info"
      const logger = createProcessLogger("../escape/kind", "test")
      logger.info("inside")
      const records = readAllLogRecords(logDir)
      const created = records.find((r) => r.message === "inside")
      assert.ok(created && typeof created.log_path === "string")
      assert.equal(path.dirname(created.log_path), logDir)
    } finally {
      if (prevLogDir === undefined) delete process.env.CHARIOX_LOG_DIR
      else process.env.CHARIOX_LOG_DIR = prevLogDir
      if (prevLevel === undefined) delete process.env.CHARIOX_LOG_LEVEL
      else process.env.CHARIOX_LOG_LEVEL = prevLevel
    }
  } finally {
    rmSync(logDir, { recursive: true, force: true })
  }
})
