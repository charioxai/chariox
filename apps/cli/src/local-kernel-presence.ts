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
  if (!rawHost || /[\s/\\?#@\u0000-\u001f\u007f]/.test(rawHost)) return false
  try {
    const parsed = new URL(`ws://${formatHostForUrl(rawHost)}:1/kernel`)
    return parsed.pathname === "/kernel" && !parsed.username && !parsed.password
  } catch {
    return false
  }
}

export function localKernelEndpoint(presence: LocalKernelPresence): string {
  const host = formatHostForUrl(presence.host)
  return `ws://${host}:${presence.port}/kernel`
}

function readPresence(path: string, nowMs: number): LocalKernelPresence[] {
  let fd: number | null = null
  try {
    fd = openSync(path, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK)
    const stat = fstatSync(fd)
    if (!stat.isFile() || stat.size <= 0 || stat.size > maxPresenceFileBytes) {
      return []
    }
    const parsed = JSON.parse(readFileSync(fd, "utf8")) as unknown
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return []
    }
    const record = parsed as {
      readonly schema_version?: unknown
      readonly kernel_id?: unknown
      readonly machine_id?: unknown
      readonly machine_alias?: unknown
      readonly host?: unknown
      readonly port?: unknown
      readonly heartbeat_at_ms?: unknown
      readonly local_daemon_protocol_version?: unknown
    }
    const kernelId = typeof record.kernel_id === "string" ? record.kernel_id.trim() : ""
    const machineId = typeof record.machine_id === "string" ? record.machine_id.trim() : ""
    const host = typeof record.host === "string" ? record.host.trim() : ""
    const port = typeof record.port === "number" ? record.port : Number.NaN
    const heartbeatAtMs = typeof record.heartbeat_at_ms === "number" ? record.heartbeat_at_ms : Number.NaN
    if (
      record.schema_version !== presenceSchemaVersion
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
    const protocolVersion = typeof record.local_daemon_protocol_version === "number"
      && Number.isInteger(record.local_daemon_protocol_version)
      && record.local_daemon_protocol_version > 0
      ? record.local_daemon_protocol_version
      : undefined
    return [{
      kernelId,
      machineId,
      machineAlias: typeof record.machine_alias === "string" && record.machine_alias.trim()
        ? record.machine_alias.trim()
        : null,
      host,
      port,
      heartbeatAtMs,
      ...(protocolVersion !== undefined ? { protocolVersion } : {}),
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
