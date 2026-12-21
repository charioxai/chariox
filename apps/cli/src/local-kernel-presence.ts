import { lstatSync, readFileSync, readdirSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"

const presenceSchemaVersion = 1
export const localKernelPresenceFreshnessMs = 30_000
const maximumLocalKernelPresences = 128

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

export function localKernelEndpoint(presence: LocalKernelPresence): string {
  const rawHost = presence.host.trim()
  const host = rawHost.includes(":") && !rawHost.startsWith("[") ? `[${rawHost}]` : rawHost
  return `ws://${host}:${presence.port}/kernel`
}

const MAX_PRESENCE_FILE_BYTES = 65_536

function isValidPresenceHost(host: string): boolean {
  if (!host || host.length > 255 || /[\s/@?#\\]/.test(host)) return false
  if (host.includes(":")) {
    return /^[0-9a-fA-F:]+$/.test(host)
  }
  return !host.includes("[") && !host.includes("]")
}

function readPresence(path: string, nowMs: number): LocalKernelPresence[] {
  if (!Number.isFinite(nowMs)) return []
  try {
    const stat = lstatSync(path)
    if (!stat.isFile() || stat.isSymbolicLink() || stat.size > MAX_PRESENCE_FILE_BYTES) {
      return []
    }
    const parsed = JSON.parse(readFileSync(path, "utf8")) as unknown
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
    if (
      record.schema_version !== presenceSchemaVersion
      || !kernelId
      || !machineId
      || !isValidPresenceHost(host)
      || typeof record.port !== "number"
      || !Number.isInteger(record.port)
      || record.port < 1
      || record.port > 65_535
      || typeof record.heartbeat_at_ms !== "number"
      || !Number.isFinite(record.heartbeat_at_ms)
      || record.heartbeat_at_ms <= 0
      || Math.abs(nowMs - record.heartbeat_at_ms) > localKernelPresenceFreshnessMs
    ) {
      return []
    }
    return [{
      kernelId,
      machineId,
      machineAlias: typeof record.machine_alias === "string" && record.machine_alias.trim() ? record.machine_alias.trim() : null,
      host,
      port: record.port,
      heartbeatAtMs: record.heartbeat_at_ms,
      ...(typeof record.local_daemon_protocol_version === "number"
        && Number.isSafeInteger(record.local_daemon_protocol_version)
        && record.local_daemon_protocol_version > 0
        ? { protocolVersion: record.local_daemon_protocol_version } : {}),
    }]
  } catch {
    return []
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
