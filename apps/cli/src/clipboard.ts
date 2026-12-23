import { spawn } from "node:child_process"
import process from "node:process"

type ClipboardRenderer = {
  copyToClipboardOSC52(text: string): boolean
}

export type ClipboardCopyResult = "copied" | "requested" | "unavailable"

export function clipboardCopyMessage(result: ClipboardCopyResult): string {
  if (result === "copied") return "copied to local clipboard"
  if (result === "requested") return "clipboard request sent (OSC 52, unconfirmed); if empty, use native selection and Copy"
  return "clipboard unavailable; use native selection and your terminal's Copy command"
}

export async function copyTextToClipboard(
  text: string,
  renderer: ClipboardRenderer,
  options: {
    remote?: boolean
    nativeCopy?: (text: string) => Promise<void>
  } = {},
): Promise<ClipboardCopyResult> {
  // A clipboard helper on the SSH host cannot confirm the user's clipboard.
  if (!(options.remote ?? isSshTerminal())) {
    try {
      await (options.nativeCopy ?? copyTextNatively)(text)
      return "copied"
    } catch { /* Try the terminal transport, retaining an honest fallback. */ }
  }
  // OSC 52 is a request, never an acknowledgement. OpenTUI declines it for
  // terminals without support; never write around its output.
  try {
    if (renderer.copyToClipboardOSC52(text)) return "requested"
  } catch { /* Terminal failure must not be reported as a successful copy. */ }
  return "unavailable"
}

export function isSshTerminal(): boolean {
  return Boolean(process.env.SSH_CONNECTION || process.env.SSH_CLIENT || process.env.SSH_TTY)
}

async function copyTextNatively(text: string) {
  if (process.platform === "darwin") {
    await runClipboardCommand("pbcopy", [], text)
    return
  }

  if (process.platform === "win32") {
    await runClipboardCommand("clip.exe", [], text)
    return
  }

  if (!process.env.WAYLAND_DISPLAY && !process.env.DISPLAY) {
    throw new Error("No local desktop clipboard")
  }

  const commands: Array<[string, string[]]> = process.env.WAYLAND_DISPLAY
    ? [
        ["wl-copy", []],
        ["xclip", ["-selection", "clipboard"]],
        ["xsel", ["--clipboard", "--input"]],
      ]
    : [
        ["xclip", ["-selection", "clipboard"]],
        ["xsel", ["--clipboard", "--input"]],
        ["wl-copy", []],
      ]

  let lastError: unknown = new Error("No clipboard command available")
  for (const [command, args] of commands) {
    try {
      await runClipboardCommand(command, args, text)
      return
    } catch (error) {
      lastError = error
    }
  }

  throw lastError
}

function runClipboardCommand(command: string, args: string[], text: string) {
  return new Promise<void>((resolve, reject) => {
    const child = spawn(command, args, {
      stdio: ["pipe", "ignore", "ignore"],
    })
    let settled = false
    const killChild = () => {
      // This exact child belongs to this invocation; never signal a system PID.
      if (child.exitCode === null && child.signalCode === null && Number.isInteger(child.pid) && child.pid! > 1) {
        child.kill("SIGKILL")
      }
    }
    const finish = (cb: () => void) => {
      if (settled) return
      settled = true
      clearTimeout(timer)
      cb()
    }

    const timer = setTimeout(() => {
      killChild()
      finish(() => reject(new Error("clipboard helper timed out")))
    }, 2_000)
    timer.unref()
    child.once("error", (error) => finish(() => reject(error)))
    child.once("close", (code) => {
      finish(() => {
        if (code === 0) {
          resolve()
          return
        }
        reject(new Error(`${command} exited with code ${code ?? "unknown"}`))
      })
    })

    child.stdin?.once("error", (error) => {
      killChild()
      finish(() => reject(error))
    })
    child.stdin?.end(text)
  })
}
