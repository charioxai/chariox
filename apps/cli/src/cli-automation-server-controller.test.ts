import assert from "node:assert/strict"
import test from "node:test"

import {
  createCliAutomationServerController,
  type CliAutomationServerControllerDeps,
} from "./cli-automation-server-controller.js"
import type { CliAutomationServer } from "./cli-automation.js"

test("cli automation server controller stays idle without a socket path", async () => {
  const harness = createHarness({ socketPath: undefined })

  harness.controller.start()
  await Promise.resolve()
  harness.controller.stop()

  assert.deepEqual(harness.calls(), [])
})

test("cli automation server controller starts and stops the automation socket", async () => {
  const server = fakeServer("server-1")
  const harness = createHarness({ server })

  harness.controller.start()
  await harness.flushStart()
  harness.controller.stop()

  assert.deepEqual(harness.calls(), [
    "start:/tmp/chariox.sock",
    "info:cli automation socket listening:/tmp/chariox.sock",
    "stop:server-1:/tmp/chariox.sock",
  ])
})

test("cli automation server controller reports start failures", async () => {
  const harness = createHarness({
    startError: new Error("bind failed"),
  })

  harness.controller.start()
  await harness.flushStart()
  harness.controller.stop()

  assert.deepEqual(harness.calls(), [
    "start:/tmp/chariox.sock",
    "error:failed to start cli automation socket:/tmp/chariox.sock:bind failed",
    "flash:automation socket failed: bind failed:error",
  ])
})

function createHarness(options: {
  socketPath?: string | undefined
  server?: CliAutomationServer
  startError?: Error
} = {}) {
  const calls: string[] = []
  let startPromise: Promise<void> | null = null
  const socketPath = Object.hasOwn(options, "socketPath")
    ? options.socketPath
    : "/tmp/chariox.sock"
  const deps: CliAutomationServerControllerDeps = {
    socketPath,
    handleRequest: () => ({ ok: true }),
    startServer: async ({ socketPath: requestedSocketPath, onListening }) => {
      calls.push(`start:${requestedSocketPath}`)
      if (options.startError) {
        throw options.startError
      }
      onListening?.(requestedSocketPath)
      return options.server ?? fakeServer("server-default")
    },
    stopServer: (server, stoppedSocketPath) => {
      calls.push(`stop:${String((server as { id?: unknown }).id)}:${stoppedSocketPath}`)
    },
    formatError: (error) => error instanceof Error ? error.message : String(error),
    logger: {
      info: (message, fields) => {
        calls.push(`info:${message}:${String(fields?.socket_path)}`)
      },
      error: (message, fields) => {
        calls.push(`error:${message}:${String(fields?.socket_path)}:${String(fields?.error)}`)
      },
    },
    flashFooter: (message, tone) => {
      calls.push(`flash:${message}:${tone}`)
    },
  }
  const controller = createCliAutomationServerController({
    ...deps,
    startServer: (startOptions) => {
      const started = deps.startServer(startOptions)
      startPromise = started.then(() => undefined, () => undefined)
      return started
    },
  })

  return {
    controller,
    calls: () => calls,
    flushStart: async () => {
      await startPromise
      await Promise.resolve()
    },
  }
}

function fakeServer(id: string): CliAutomationServer {
  return { id } as unknown as CliAutomationServer
}

test("cli automation server controller stops late-resolving server when stopped mid-start and ignores duplicate start", async () => {
  const calls: string[] = []
  let resolveStart!: (server: CliAutomationServer) => void
  const controller = createCliAutomationServerController({
    socketPath: "/tmp/chariox-late.sock",
    handleRequest: () => ({ ok: true }),
    startServer: async ({ socketPath, onListening }) => {
      calls.push(`start:${socketPath}`)
      return await new Promise<CliAutomationServer>((resolve) => {
        resolveStart = (srv) => {
          onListening?.(socketPath)
          resolve(srv)
        }
      })
    },
    stopServer: (srv, socketPath) => {
      calls.push(`stop:${String((srv as { id?: unknown }).id)}:${socketPath}`)
    },
    formatError: (error) => String(error),
    logger: {
      info: (msg) => calls.push(`info:${msg}`),
      error: (msg) => calls.push(`error:${msg}`),
    },
    flashFooter: (msg) => calls.push(`flash:${msg}`),
  })

  controller.start()
  controller.start()
  controller.stop()
  resolveStart(fakeServer("late-srv"))
  await Promise.resolve()
  await Promise.resolve()

  assert.deepEqual(calls, [
    "start:/tmp/chariox-late.sock",
    "stop:late-srv:/tmp/chariox-late.sock",
  ])
})

test("cli automation server controller suppresses start errors after stop and allows restart after failure", async () => {
  const calls: string[] = []
  let rejectStart!: (error: Error) => void
  let attempt = 0
  const controller = createCliAutomationServerController({
    socketPath: "/tmp/chariox-err.sock",
    handleRequest: () => ({ ok: true }),
    startServer: async ({ socketPath }) => {
      attempt += 1
      calls.push(`start-${attempt}:${socketPath}`)
      if (attempt === 1) {
        return await new Promise<CliAutomationServer>((_, reject) => { rejectStart = reject })
      }
      return fakeServer(`srv-${attempt}`)
    },
    stopServer: (srv) => calls.push(`stop:${String((srv as { id?: unknown }).id)}`),
    formatError: (error) => error instanceof Error ? error.message : String(error),
    flashFooter: (msg) => calls.push(`flash:${msg}`),
  })

  controller.start()
  controller.stop()
  rejectStart(new Error("aborted"))
  await Promise.resolve()
  await Promise.resolve()
  assert.deepEqual(calls, ["start-1:/tmp/chariox-err.sock"])

  controller.start()
  await Promise.resolve()
  await Promise.resolve()
  controller.stop()
  assert.deepEqual(calls, [
    "start-1:/tmp/chariox-err.sock",
    "start-2:/tmp/chariox-err.sock",
    "stop:srv-2",
  ])
})
