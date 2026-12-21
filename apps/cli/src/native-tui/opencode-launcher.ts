import { type ChildProcess, spawn } from "node:child_process"
import process from "node:process"
import { setTimeout as sleep } from "node:timers/promises"

export type OpenCodeServerProcess = ChildProcess

export async function startOpenCodeServer(baseUrl: string, workingDirectory: string): Promise<OpenCodeServerProcess> {
  const url = assertLocalStructuredEndpoint(baseUrl)
  const executable = process.env.CHARIOX_OPENCODE_BIN?.trim() || "opencode"
  const hostname = url.hostname.startsWith("[") && url.hostname.endsWith("]")
    ? url.hostname.slice(1, -1)
    : url.hostname
  const child = spawn(executable, [
    "serve",
    "--hostname",
    hostname,
    "--port",
    url.port,
  ], {
    cwd: workingDirectory,
    stdio: ["ignore", "ignore", "inherit"],
    env: openCodeEnvironment(),
  })
  let spawnFailure: Error | undefined
  child.once("error", (error) => {
    spawnFailure = error
  })
  const checkSpawnFailure = () => {
    if (spawnFailure) {
      throw new Error(`opencode serve failed to start: ${spawnFailure.message}`)
    }
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(`opencode serve exited before becoming ready with ${child.signalCode ?? child.exitCode}`)
    }
  }
  const deadline = Date.now() + 15_000
  try {
    while (Date.now() < deadline) {
      checkSpawnFailure()
      if (await openCodeHealthIsReady(baseUrl)) return child
      checkSpawnFailure()
      await sleep(100)
    }
    throw new Error(`timed out waiting for opencode serve at ${baseUrl}`)
  } catch (error) {
    if (child.exitCode === null && child.signalCode === null && typeof child.pid === "number" && child.pid > 0) {
      child.kill("SIGTERM")
    }
    throw error
  }
}

export async function runOpenCodeAttach(options: {
  proxyUrl: string
  providerSessionId: string
  workingDirectory: string
}): Promise<void> {
  const executable = process.env.CHARIOX_OPENCODE_BIN?.trim() || "opencode"
  const args = [
    "attach",
    options.proxyUrl,
    "--session",
    options.providerSessionId,
    "--dir",
    options.workingDirectory,
  ]
  await new Promise<void>((resolve, reject) => {
    const child = spawn(executable, args, {
      stdio: "inherit",
      env: openCodeEnvironment(),
    })
    child.once("error", reject)
    child.once("exit", (code, signal) => {
      if (code === 0) {
        resolve()
        return
      }
      reject(new Error(`opencode attach exited with ${signal ?? code}`))
    })
  })
}

/** Row 989: the person decides when OpenCode updates, so OpenCode never updates itself under Chariox. */
function openCodeEnvironment(): NodeJS.ProcessEnv {
  return { ...process.env, OPENCODE_DISABLE_AUTOUPDATE: "true" }
}

function assertLocalStructuredEndpoint(endpoint: string): URL {
  const url = new URL(endpoint)
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    throw new Error(`native OpenCode endpoint must use http or https; got ${endpoint}`)
  }
  const hostname = url.hostname.startsWith("[") && url.hostname.endsWith("]")
    ? url.hostname.slice(1, -1)
    : url.hostname
  if (hostname !== "127.0.0.1" && hostname !== "localhost" && hostname !== "::1") {
    throw new Error(`native OpenCode TUI mode only supports local provider endpoints for now; got ${endpoint}`)
  }
  const port = Number(url.port)
  if (!url.port || !Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error(`native OpenCode endpoint must include a TCP port; got ${endpoint}`)
  }
  return url
}

async function openCodeHealthIsReady(baseUrl: string): Promise<boolean> {
  try {
    const response = await fetch(new URL("/global/health", baseUrl), {
      signal: AbortSignal.timeout(1_000),
    })
    return response.ok
  } catch {
    return false
  }
}
