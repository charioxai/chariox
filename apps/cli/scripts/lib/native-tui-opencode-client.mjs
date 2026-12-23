import { spawn } from "node:child_process"
import { readdir, readFile } from "node:fs/promises"

const RUN_TIMEOUT_MS = 240_000

export function clientPassword(commandLine, environment, proxyUrl) {
  const args = commandLine.split("\0")
  if (args[args.indexOf("--server") + 1] !== proxyUrl) return null
  const entry = environment.split("\0").find((value) => value.startsWith("OPENCODE_PASSWORD="))
  return entry?.slice("OPENCODE_PASSWORD=".length) || null
}

/** The proxy only answers the client that Chariox started, so a drill reads the password from that client's process. */
export async function openCodeClientPassword(proxyUrl) {
  for (const pid of (await readdir("/proc")).filter((name) => /^\d+$/.test(name))) {
    const read = (name) => readFile(`/proc/${pid}/${name}`, "utf8").catch(() => "")
    const commandLine = await read("cmdline")
    if (!commandLine.includes(proxyUrl)) continue
    const password = clientPassword(commandLine, await read("environ"), proxyUrl)
    if (password) return password
  }
  throw new Error(`no OpenCode client is connected to ${proxyUrl}`)
}

/** Sends one message to the same conversation through the proxy, with OpenCode's own `run` command. */
export async function runOpenCodeMessage({ proxyUrl, providerSessionId, worktree, prompt, file }) {
  const executable = process.env.CHARIOX_OPENCODE_BIN?.trim() || "opencode"
  const password = await openCodeClientPassword(proxyUrl)
  await new Promise((resolve, reject) => {
    const child = spawn(executable, [
      "run",
      "--server",
      proxyUrl,
      "--session",
      providerSessionId,
      ...(file ? ["--file", file] : []),
      prompt,
    ], {
      cwd: worktree,
      env: { ...process.env, OPENCODE_PASSWORD: password },
      stdio: ["ignore", "pipe", "pipe"],
    })
    let output = ""
    const timer = setTimeout(() => {
      child.kill("SIGTERM")
      reject(new Error(`opencode run timed out\n${output}`))
    }, RUN_TIMEOUT_MS)
    child.stdout.on("data", (chunk) => { output += chunk.toString("utf8") })
    child.stderr.on("data", (chunk) => { output += chunk.toString("utf8") })
    child.once("error", (error) => {
      clearTimeout(timer)
      reject(error)
    })
    child.once("exit", (code, signal) => {
      clearTimeout(timer)
      if (code === 0) resolve()
      else reject(new Error(`opencode run exited with ${signal ?? code}\n${output}`))
    })
  })
}

/** What OpenCode's client sends when a person enters `/name arguments`. */
export async function runOpenCodeCommand({ proxyUrl, providerSessionId, name, text }) {
  const password = await openCodeClientPassword(proxyUrl)
  const response = await fetch(`${proxyUrl}/api/session/${providerSessionId}/command`, {
    method: "POST",
    headers: {
      authorization: `Basic ${Buffer.from(`opencode:${password}`).toString("base64")}`,
      "content-type": "application/json",
    },
    body: JSON.stringify({ name, text }),
  })
  if (!response.ok) throw new Error(`OpenCode command answered ${response.status}: ${await response.text()}`)
}
