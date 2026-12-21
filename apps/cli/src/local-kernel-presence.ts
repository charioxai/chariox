import { readFileSync, readdirSync } from "node:fs"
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

function readPresence(path: string, nowMs: number): LocalKernelPresence[] {
  try {
    const parsed = JSON.parse(readFileSync(path, "utf8")) as unknown
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return []
    const record = parsed as Record<string, unknown>
    const own = (key: string) => (Object.hasOwn(record, key) ? record[key] : undefined)
    const schemaVersion = own("schema_version")
    const kernelId = own("kernel_id")
    const machineId = own("machine_id")
    const machineAlias = own("machine_alias")
    const host = own("host")
    const port = own("port")
    const heartbeatAtMs = own("heartbeat_at_ms")
    const protocolVersion = own("local_daemon_protocol_version")
    if (
      schemaVersion !== presenceSchemaVersion
      || typeof kernelId !== "string" || !kernelId.trim()
      || typeof machineId !== "string" || !machineId.trim()
      || typeof host !== "string" || !host.trim()
      || typeof port !== "number" || !Number.isInteger(port) || port < 1 || port > 65_535
      || typeof heartbeatAtMs !== "number" || !Number.isFinite(heartbeatAtMs) || heartbeatAtMs <= 0
      || !Number.isFinite(nowMs)
      || Math.abs(nowMs - heartbeatAtMs) > localKernelPresenceFreshnessMs
    ) {
      return []
    }
    return [{
      kernelId: kernelId.trim(),
      machineId: machineId.trim(),
      machineAlias: typeof machineAlias === "string" && machineAlias.trim() ? machineAlias.trim() : null,
      host: host.trim(),
      port,
      heartbeatAtMs,
      ...(typeof protocolVersion === "number" && Number.isInteger(protocolVersion) && protocolVersion > 0
        ? { protocolVersion } : {}),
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
