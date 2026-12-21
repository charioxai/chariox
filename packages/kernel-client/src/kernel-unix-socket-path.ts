import { createHash } from "node:crypto"
import { join, resolve } from "node:path"

export function kernelSocketConfigRoot(environment: NodeJS.ProcessEnv = process.env): string {
  const charioxHome = environment.CHARIOX_HOME?.trim()
  if (charioxHome) return charioxHome
  const xdgConfigHome = environment.XDG_CONFIG_HOME?.trim()
  if (xdgConfigHome) return join(xdgConfigHome, "chariox")
  const home = environment.HOME?.trim()
  if (home) return join(home, ".chariox")
  const tmp = environment.TMPDIR?.trim() || "/tmp"
  return join(tmp, "chariox", "config")
}

/** Matches DaemonConfig: private UID directory, full SHA-256 of home and ID. */
export function defaultKernelUnixSocketPath(
  kernelId: string,
  configRoot = kernelSocketConfigRoot(),
  uid = process.geteuid?.(),
): string {
  if (typeof uid !== "number" || !Number.isSafeInteger(uid) || uid < 0) {
    throw new Error("Kernel Unix access requires a Unix OS user")
  }
  if (typeof kernelId !== "string" || !kernelId.trim() || kernelId.includes("\0")) {
    throw new Error("Kernel Unix access requires a valid kernel id")
  }
  const hash = createHash("sha256").update("chariox-unix-socket-v1\0")
    .update(resolve(configRoot)).update("\0").update(kernelId).digest("hex")
  return `/tmp/chariox-${uid}/${hash}.sock`
}
