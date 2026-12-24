import { readdir, readFile } from "node:fs/promises"
import { basename } from "node:path"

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

async function post(proxyUrl, path, body) {
  const password = await openCodeClientPassword(proxyUrl)
  const response = await fetch(`${proxyUrl}${path}`, {
    method: "POST",
    headers: {
      authorization: `Basic ${Buffer.from(`opencode:${password}`).toString("base64")}`,
      "content-type": "application/json",
    },
    body: JSON.stringify(body),
  })
  if (!response.ok) throw new Error(`OpenCode answered ${response.status} to ${path}: ${await response.text()}`)
}

/**
 * What OpenCode's client sends when a person enters a message. OpenCode's own `run`
 * cannot stand in for it: it refuses every permission question and waits for a
 * message id that the kernel replaces.
 */
export async function runOpenCodeMessage({ proxyUrl, providerSessionId, prompt, file }) {
  await post(proxyUrl, `/api/session/${providerSessionId}/prompt`, {
    text: prompt,
    files: file
      ? [{ uri: `data:text/plain;base64,${(await readFile(file)).toString("base64")}`, name: basename(file) }]
      : [],
    agents: [],
    delivery: "steer",
  })
}

/** What OpenCode's client sends when a person enters `/name arguments`. */
export async function runOpenCodeCommand({ proxyUrl, providerSessionId, name, text }) {
  await post(proxyUrl, `/api/session/${providerSessionId}/command`, { name, text })
}
