import assert from "node:assert/strict"
import test from "node:test"

import { approvalCountdown, createKernelClock } from "./kernel-clock.js"
import { reconcileComposerCatalogs } from "./composer-catalog-reconciliation.js"
import { createComputerCommandController } from "./computer-command-controller.js"
import { compactFooterSummary } from "./footer-summary-compact.js"
import { createKernelConnectionDisplay } from "./kernel-connection-display.js"

test("kernel-clock guards non-finite countdowns and non-finite monotonic clocks", async () => {
  assert.equal(approvalCountdown(Number.NaN), "Checking expiry…")
  assert.equal(approvalCountdown(Number.POSITIVE_INFINITY), "Checking expiry…")
  assert.equal(approvalCountdown(5_000), "0:05 left")

  const badClock = createKernelClock(async () => 1_000, () => Number.NaN)
  await assert.rejects(badClock.synchronize(), /Kernel time is unavailable/)
  assert.equal(badClock.now(), null)
})

test("composer-catalog-reconciliation does not reuse cache when revisions are blank or missing", async () => {
  let providerCalls = 0
  let commandCalls = 0
  let terminalCalls = 0
  await reconcileComposerCatalogs(
    {
      providerCatalog: { providers: [] } as never,
      providerCommandCatalogs: {} as never,
      terminalCommandCatalog: { commands: [] } as never,
      catalogRevisions: {
        provider_catalog: "",
        provider_commands: "",
        terminal_commands: "",
        provider_accounts: "",
      },
    },
    {
      revisions: async () => ({
        provider_catalog: "",
        provider_commands: "",
        terminal_commands: "",
        provider_accounts: "",
      }),
      provider: async () => { providerCalls += 1; return { providers: [] } as never },
      providerCommands: async () => { commandCalls += 1; return {} as never },
      terminalCommands: async () => { terminalCalls += 1; return { commands: [] } as never },
    },
  )
  assert.equal(providerCalls, 1)
  assert.equal(commandCalls, 1)
  assert.equal(terminalCalls, 1)
})

test("computer-command-controller rejects prototype-inherited responses and blank surface ids", async () => {
  const inheritedClient = {
    send: async <T>() => Object.create({
      KernelBrowser: { result: { surface_id: "s1", generation: "1", width: 100, height: 100 } },
    }) as T,
  }
  const c1 = createComputerCommandController({ client: inheritedClient, appendNotice: () => {} })
  await assert.rejects(c1.handle(["state"]), /Desktop command failed/)

  const blankSurfaceClient = {
    send: async <T>() => ({
      KernelBrowser: { result: { surface_id: "   ", generation: "1" } },
    }) as T,
  }
  const c2 = createComputerCommandController({ client: blankSurfaceClient, appendNotice: () => {} })
  await assert.rejects(c2.handle(["takeover"]), /Desktop is unavailable/)
})

test("footer-summary-compact preserves text for NaN or Infinity maxWidth instead of returning ellipsis", () => {
  assert.equal(compactFooterSummary("ready • 2 agents", Number.NaN), "ready • 2 agents")
  assert.equal(compactFooterSummary("ready • 2 agents", Number.POSITIVE_INFINITY), "ready • 2 agents")
  assert.equal(compactFooterSummary(null as unknown as string, 10), "")
})

test("kernel-connection-display ignores stale reconnect timer after resume and new disconnect", () => {
  const callbacks: Array<() => void> = []
  let statusLine = "connected"
  const display = createKernelConnectionDisplay({
    setStatusLine: (msg) => { statusLine = msg },
    updateSessionChrome: () => {},
    connectedStatusLine: "connected",
    timer: {
      setTimeout: (cb) => {
        callbacks.push(cb)
        return callbacks.length as unknown as ReturnType<typeof setTimeout>
      },
      clearTimeout: () => {},
    },
  })

  display.closed()
  assert.equal(statusLine, "Reconnecting to the Chariox kernel…")
  display.resumed()
  assert.equal(statusLine, "connected")
  display.closed()
  assert.equal(statusLine, "Reconnecting to the Chariox kernel…")

  // Firing stale first timer must NOT flip the second reconnect cycle to Disconnected
  callbacks[0]?.()
  assert.equal(statusLine, "Reconnecting to the Chariox kernel…")
  callbacks[1]?.()
  assert.equal(statusLine, "Disconnected from the Chariox kernel · showing last known data")
})
