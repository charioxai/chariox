import process from "node:process"
import { spawn } from "node:child_process"

export const TERMINAL_LINK_OPEN_HINT = "Open: Cmd-click the link.\nTerminal.app: Cmd-double-click.\nCopy: select the link, then Cmd-C."

function isSafeExternalUrl(url: string): boolean {
  if (typeof url !== "string" || !url.trim()) return false
  for (let index = 0; index < url.length; index += 1) {
    const code = url.charCodeAt(index)
    if (code <= 0x1f || code === 0x7f) return false
  }
  try {
    const parsed = new URL(url)
    return parsed.protocol === "https:" || parsed.protocol === "http:"
  } catch {
    return false
  }
}

export async function openExternalUrl(url: string): Promise<boolean> {
  if (!isSafeExternalUrl(url)) return false
  const command = process.platform === "darwin"
    ? "open"
    : process.platform === "win32"
      ? "rundll32.exe"
      : "xdg-open"
  const args = process.platform === "win32" ? ["url.dll,FileProtocolHandler", url] : [url]
  return await new Promise((resolve) => {
    const child = spawn(command, args, {
      detached: true,
      stdio: "ignore",
    })
    child.once("error", () => resolve(false))
    child.once("spawn", () => {
      child.unref()
      resolve(true)
    })
  })
}
