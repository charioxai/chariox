import { closeSync, constants as fsConstants, fstatSync, openSync, readFileSync, readdirSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"

const presenceSchemaVersion = 1
export const localKernelPresenceFreshnessMs = 30_000
const maximumLocalKernelPresences = 128
const maxPresenceFileBytes = 64 * 1024

export type LocalKernelPresence = {
  readonly kernelId: string
  readonly machineId: string
  readonly machineAlias?: string | null
  readonly host: string
  readonly port: number
  readonly heartbeatAtMs: number
  readonly protocolVersion?: number
}

export function loadLocalKernelPresences(
  directory = defaultActiveKernelRegistryDir(),
  nowMs = Date.now(),
): LocalKernelPresence[] {
  try {
    return readdirSync(directory, { withFileTypes: true })
      .filter((entry) => entry.isFile() && entry.name.endsWith(".json"))
      .flatMap((entry) => readPresence(join(directory, entry.name), nowMs))
      .sort((left, right) => right.heartbeatAtMs - left.heartbeatAtMs)
      .slice(0, maximumLocalKernelPresences)
  } catch {
    return []
  }
}

/** A kernel with a fresh presence lease on this machine; a slice never counts as local. */
export function isKernelOnThisMachine(
  kernelId: string | null | undefined,
  directory?: string,
  nowMs = Date.now(),
): boolean {
  if (!kernelId || kernelId.startsWith("slice:")) return false
  return loadLocalKernelPresences(directory, nowMs).some((presence) => presence.kernelId === kernelId)
}

function formatHostForUrl(rawHost: string): string {
  const bare = rawHost.startsWith("[") && rawHost.endsWith("]") ? rawHost.slice(1, -1) : rawHost
  return bare.includes(":") ? `[${bare}]` : bare
}

function isValidPresenceHost(rawHost: string): boolean {
  if (!rawHost || rawHost.length > 255 || /[\s/\\?#@\u0000-\u001f\u007f]/.test(rawHost)) return false
  try {
    const parsed = new URL(`ws://${formatHostForUrl(rawHost)}:1/kernel`)
    return parsed.pathname === "/kernel" && !parsed.username && !parsed.password
  } catch {
    return false
  }
}

export function localKernelEndpoint(presence: LocalKernelPresence): string {
  const host = formatHostForUrl(presence.host.trim())
  return `ws://${host}:${presence.port}/kernel`
}

function readPresence(path: string, nowMs: number): LocalKernelPresence[] {
  if (!Number.isFinite(nowMs)) return []
  let fd: number | null = null
  try {
    fd = openSync(path, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK)
    const stat = fstatSync(fd)
    if (!stat.isFile() || stat.size <= 0 || stat.size > maxPresenceFileBytes) {
      return []
    }
    const record = JSON.parse(readFileSync(fd, "utf8")) as unknown
    if (!record || typeof record !== "object" || Array.isArray(record)) {
      return []
    }
    const own = (key: string): unknown => Object.hasOwn(record, key) ? (record as Record<string, unknown>)[key] : undefined
    const text = (key: string): string => {
      const value = own(key)
      return typeof value === "string" ? value.trim() : ""
    }
    const number = (key: string): number => {
      const value = own(key)
      return typeof value === "number" ? value : Number.NaN
    }
    const kernelId = text("kernel_id")
    const machineId = text("machine_id")
    const host = text("host")
    const port = number("port")
    const heartbeatAtMs = number("heartbeat_at_ms")
    const protocolVersion = number("local_daemon_protocol_version")
    if (
      own("schema_version") !== presenceSchemaVersion
      || !kernelId
      || !machineId
      || !isValidPresenceHost(host)
      || !Number.isInteger(port)
      || port < 1
      || port > 65_535
      || !Number.isFinite(heartbeatAtMs)
      || heartbeatAtMs <= 0
      || Math.abs(nowMs - heartbeatAtMs) > localKernelPresenceFreshnessMs
    ) {
      return []
    }
    return [{
      kernelId,
      machineId,
      machineAlias: text("machine_alias") || null,
      host,
      port,
      heartbeatAtMs,
      ...(Number.isSafeInteger(protocolVersion) && protocolVersion > 0 ? { protocolVersion } : {}),
    }]
  } catch {
    return []
  } finally {
    if (fd !== null) closeSync(fd)
  }
}

function defaultActiveKernelRegistryDir(): string {
  const explicit = process.env.CHARIOX_ACTIVE_KERNEL_REGISTRY_DIR?.trim()
  if (explicit) {
    return explicit
  }
  // Mirrors the kernel's config dir: CHARIOX_HOME, then XDG_CONFIG_HOME/chariox, then ~/.chariox.
  const charioxHome = process.env.CHARIOX_HOME?.trim()
  if (charioxHome) {
    return join(charioxHome, "kernels", "active")
  }
  const xdgConfigHome = process.env.XDG_CONFIG_HOME?.trim()
  return xdgConfigHome
    ? join(xdgConfigHome, "chariox", "kernels", "active")
    : join(homedir(), ".chariox", "kernels", "active")
}
