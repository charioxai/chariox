import { spawn } from "node:child_process"
import process from "node:process"

/** OpenCode reads the password of the server it starts or joins here. */
const PASSWORD_ENV = "OPENCODE_PASSWORD"

export async function runOpenCodeClient(options: {
  proxyUrl: string
  password: string
  providerSessionId: string
  workingDirectory: string
}): Promise<void> {
  const executable = process.env.CHARIOX_OPENCODE_BIN?.trim() || "opencode"
  const args = [
    "--server",
    options.proxyUrl,
    "--session",
    options.providerSessionId,
    options.workingDirectory,
  ]
  await new Promise<void>((resolve, reject) => {
    const child = spawn(executable, args, {
      stdio: "inherit",
      // Row 989: the person decides when OpenCode updates, so OpenCode never updates itself under Chariox.
      env: { ...process.env, OPENCODE_DISABLE_AUTOUPDATE: "true", [PASSWORD_ENV]: options.password },
    })
    child.once("error", reject)
    child.once("exit", (code, signal) => {
      if (code === 0) {
        resolve()
        return
      }
      reject(new Error(`opencode exited with ${signal ?? code}`))
    })
  })
}
