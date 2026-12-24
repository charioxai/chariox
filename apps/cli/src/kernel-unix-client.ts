import { closeSync, constants as fsConstants, fstatSync, openSync, readFileSync, readdirSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"
import { LocalIpcClient, type LocalIpcClientOptions } from "@chariox/kernel-client/ipc"
import { defaultKernelUnixSocketPath, kernelSocketConfigRoot } from "@chariox/kernel-client/kernel-unix-socket-path"
import { CommandFailure } from "./agent-command-table.js"
import { loadLocalKernelPresences } from "./local-kernel-presence.js"

type RunningKernel = { readonly kernelId: string; readonly home: string; readonly host: string; readonly port: number }

/** The default home and, unless CHARIOX_HOME picks one, the homes Setup creates. */
export function kernelHomes(configRoot = kernelSocketConfigRoot()): string[] {
  const homes = [configRoot]
  if (!process.env.CHARIOX_HOME) {
    const installs = join(homedir(), ".chariox/dev/machines")
    try {
      for (const entry of readdirSync(installs, { withFileTypes: true }).filter(e => e.isDirectory() && /^[a-z][a-z0-9-]{0,47}$/.test(e.name)).slice(0, 128)) homes.push(join(installs, entry.name))
    } catch { /* no Setup installs */ }
  }
  return homes
}

/** Kernels of this OS user with a fresh heartbeat in one of those homes. */
export function runningKernels(configRoot = kernelSocketConfigRoot()): RunningKernel[] {
  return kernelHomes(configRoot).flatMap(home => loadLocalKernelPresences(join(home, "kernels/active")).map(presence => ({ kernelId: presence.kernelId, home, host: presence.host, port: presence.port })))
}

/** The kernel that is running now, found by its heartbeat; retained registry identities say nothing about liveness. */
function discoveredKernel(configRoot: string, endpoint: string | undefined): RunningKernel {
  const running = runningKernels(configRoot).filter(kernel => !endpoint || `${kernel.host}:${kernel.port}` === endpoint)
  if (running.length === 1) return running[0]!
  if (running.length === 0) {
    const which = endpoint ? `No running Chariox kernel serves ${endpoint}. Start it, or unset CHARIOX_KERNEL_HOST and CHARIOX_KERNEL_PORT to use the kernel that is running.` : "No Chariox kernel is running for this user. Start it (Chariox Setup with --repair, or chariox-kernel from a checkout), then run this command again."
    throw new CommandFailure("kernel_unreachable", `${which} To use a kernel in another home, set CHARIOX_HOME or pass --socket PATH.`)
  }
  const choices = running.map(kernel => `home ${kernel.home}, port ${kernel.port}: --socket ${defaultKernelUnixSocketPath(kernel.kernelId, kernel.home)} (or CHARIOX_HOME=${kernel.home})`)
  throw new CommandFailure("kernel_ambiguous", `Several Chariox kernels are running here; pick one and run this command again with it:\n${choices.join("\n")}`)
}

const MAX_ACCESS_JOB_FILE_BYTES = 4096

function readAccessJobFile(path: string): string {
  let fd: number
  try {
    fd = openSync(path, fsConstants.O_RDONLY | (fsConstants.O_NOFOLLOW ?? 0))
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code
    if (code === "ENOENT") {
      throw new CommandFailure(
        "kernel_access_ended",
        `The covered scheduled job file at ${path} is missing (the grant ended or was revoked). Run \`chariox access cover --job <name>\` from an approved agent.`,
      )
    }
    throw new CommandFailure(
      "kernel_access_not_covered",
      `Could not open CHARIOX_ACCESS_JOB_FILE (${path}): ${error instanceof Error ? error.message : String(error)}`,
    )
  }
  try {
    const stat = fstatSync(fd)
    const uid = process.getuid?.()
    if (
      !stat.isFile()
      || stat.size > MAX_ACCESS_JOB_FILE_BYTES
      || (uid !== undefined && (stat.uid !== uid || (stat.mode & 0o077) !== 0))
    ) {
      throw new CommandFailure(
        "kernel_access_not_covered",
        `CHARIOX_ACCESS_JOB_FILE (${path}) must be an owned, mode-0600 regular file created by \`chariox access cover --job\`.`,
      )
    }
    const token = readFileSync(fd, "utf8").trim()
    if (!token) {
      throw new CommandFailure(
        "kernel_access_not_covered",
        `CHARIOX_ACCESS_JOB_FILE (${path}) is empty. Run \`chariox access cover --job <name>\` from an approved agent.`,
      )
    }
    return token
  } finally {
    closeSync(fd)
  }
}

export function kernelUnixClient(socket?: string, route: Pick<LocalIpcClientOptions, "kernel" | "commandId" | "onSubscriptionEnded"> = {}): LocalIpcClient {
  const configRoot = kernelSocketConfigRoot()
  let socketPath = socket ?? process.env.CHARIOX_DAEMON_SOCKET
  if (!socketPath) {
    const { CHARIOX_KERNEL_HOST: host, CHARIOX_KERNEL_PORT: port, CHARIOX_HOME: home, CHARIOX_DAEMON_ID: daemonId } = process.env
    const endpoint = host || port ? `${host || "127.0.0.1"}:${port || "43118"}` : undefined
    let kernelId = daemonId
    let kernelHome = configRoot
    // A selection (a home, an endpoint, a scoped worker's id) names the retained identity; the bare case asks who is running.
    if (endpoint || home || daemonId) {
      try {
        const registry = JSON.parse(readFileSync(join(configRoot, "kernels", "registry.json"), "utf8")) as unknown
        const entries = typeof registry === "object" && registry !== null && !Array.isArray(registry)
          && Object.hasOwn(registry, "kernels")
          && typeof (registry as { kernels?: unknown }).kernels === "object"
          && (registry as { kernels?: unknown }).kernels !== null
          && !Array.isArray((registry as { kernels?: unknown }).kernels)
          ? (registry as { kernels: Record<string, unknown> }).kernels
          : {}
        const ownKernelId = (key: string): string | undefined => {
          if (!Object.hasOwn(entries, key)) return undefined
          const entry = entries[key]
          if (typeof entry !== "object" || entry === null || Array.isArray(entry) || !Object.hasOwn(entry, "kernel_id")) return undefined
          const candidate = (entry as { kernel_id?: unknown }).kernel_id
          return typeof candidate === "string" && candidate.trim() ? candidate : undefined
        }
        // The retained endpoint identity also names sockets for scoped slice workers.
        const entryKeys = Object.keys(entries)
        const retained = endpoint
          ? ownKernelId(endpoint)
          : ownKernelId("127.0.0.1:43118") ?? (entryKeys.length === 1 ? ownKernelId(entryKeys[0]!) : undefined)
        kernelId = retained || kernelId
      } catch { /* nothing retained for this selection: look for a running kernel */ }
    }
    if (!kernelId) ({ kernelId, home: kernelHome } = discoveredKernel(configRoot, endpoint))
    if (
      !kernelId.trim()
      || kernelId.includes("/")
      || kernelId.includes("\\")
      || kernelId.includes("\0")
      || kernelId === "."
      || kernelId === ".."
    ) {
      throw new CommandFailure("kernel_unreachable", "The kernel id is not usable. Pass --socket PATH.")
    }
    socketPath = defaultKernelUnixSocketPath(kernelId, kernelHome)
  }
  if (!socketPath.startsWith("/") || socketPath.includes("\0") || !socketPath.trim()) throw new Error("--socket requires an absolute path")
  const jobFile = process.env.CHARIOX_ACCESS_JOB_FILE?.trim()
  const accessJobToken = jobFile ? readAccessJobFile(jobFile) : undefined
  return new LocalIpcClient(`ws+unix://${socketPath}`, {
    ...route,
    ...(accessJobToken ? { accessJobToken } : {}),
    controlRequestRetryDeadlineMs: 0,
    controlResponseStallMs: 24 * 60 * 60 * 1000,
  })
}
