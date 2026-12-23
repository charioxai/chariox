import { spawn } from "node:child_process"
import { constants } from "node:fs"
import { open } from "node:fs/promises"

/** An OS lock is released on process death. It avoids stale-file races that
 * could rotate one profile twice and trigger refresh-family reuse detection. */
export async function withCloudClientProfileLock<T>(filePath: string, operation: () => Promise<T>): Promise<T> {
  if (typeof filePath !== "string" || !filePath.trim() || filePath.includes("\0")) {
    throw new Error("unsafe Cloud profile lock")
  }
  const handle = await open(filePath, constants.O_RDWR | constants.O_CREAT | constants.O_NOFOLLOW | constants.O_NONBLOCK, 0o600)
  let child: ReturnType<typeof spawn> | undefined
  let exited: Promise<void> | undefined
  try {
    const stat = await handle.stat()
    if (!stat.isFile() || stat.nlink !== 1 || (stat.mode & 0o777) !== 0o600 || (process.getuid && stat.uid !== process.getuid())) {
      throw new Error("unsafe Cloud profile lock")
    }
    const hold = "printf locked; cat >/dev/null"
    child = process.platform === "darwin"
      ? spawn("/usr/bin/lockf", ["-k", "-t", "30", filePath, "/bin/sh", "-c", hold], { stdio: ["pipe", "pipe", "ignore"] })
      : spawn("/bin/sh", ["-c", `flock -x -w 30 3 || exit; ${hold}`], { stdio: ["pipe", "pipe", "ignore", handle.fd] })
    const lockChild = child
    lockChild.stdin!.on("error", () => {})
    exited = new Promise<void>(resolve => {
      const finish = () => resolve()
      lockChild.once("close", finish)
      lockChild.once("error", finish)
    })
    await new Promise<void>((resolve, reject) => {
      lockChild.once("error", () => reject(new Error("Cloud profile OS lock is unavailable")))
      lockChild.once("exit", () => reject(new Error("Cloud profile rotation lock was not acquired")))
      lockChild.stdout!.once("data", () => resolve())
    })
    return await operation()
  } finally {
    if (child) {
      child.stdin?.end()
      await exited
    }
    await handle.close()
  }
}
