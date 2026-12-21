// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { execFile } from "node:child_process"
import { promisify } from "node:util"

function parseTicketJson(raw: string): URL | null {
  if (!raw.startsWith("{")) return null
  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  } catch {
    return null
  }
  if (!parsed || typeof parsed !== "object") return null
  const record = parsed as { readonly url?: unknown; readonly ticket?: unknown; readonly kernel_id?: unknown }
  if (typeof record.url !== "string" || typeof record.ticket !== "string" || !record.ticket.trim()) {
    return null
  }
  const base = URL.parse(record.url.trim())
  if (!base || base.protocol !== "http:" || base.hostname !== "127.0.0.1" || !base.port || base.username || base.password) {
    return null
  }
  const launch = new URL("/terminal", base.origin)
  launch.searchParams.set("local_ui", "1")
  if (typeof record.kernel_id === "string" && record.kernel_id.trim()) {
    launch.searchParams.set("machine", record.kernel_id.trim())
  }
  launch.hash = `local_ui_ticket=${encodeURIComponent(record.ticket.trim())}`
  return launch
}

export function localLaunchUrl(output: string): URL {
  const raw = output.trim()
  const url = parseTicketJson(raw) ?? URL.parse(raw)
  if (url?.protocol !== "http:" || url.hostname !== "127.0.0.1" || !url.port || url.username || url.password
    || url.pathname !== "/terminal" || url.searchParams.get("local_ui") !== "1" || url.searchParams.has("local_ui_ticket")
    || !new URLSearchParams(url.hash.slice(1)).get("local_ui_ticket")) {
    throw new Error("Invalid local launch address")
  }
  return url
}

// Keep the one-use ticket in the main process until navigation (never on a browser command line).
// Use JSON ticket mode (not `--url`) so local launch works identically on macOS and Linux.
export async function machineAddress(): Promise<URL> {
  const binary = process.env.CHARIOX_KERNEL_BIN || "chariox-kernel"
  const { stdout } = await promisify(execFile)(binary, ["--local-ui-ticket"], { timeout: 10_000, maxBuffer: 8192 })
  return localLaunchUrl(stdout)
}
