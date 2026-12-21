// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { execFile } from "node:child_process"
import { promisify } from "node:util"

export function localLaunchUrl(output: string): URL {
  const raw = output.trim()
  const url = URL.parse(raw)
  if (url?.protocol !== "http:" || url.hostname !== "127.0.0.1" || !url.port || url.username || url.password
    || url.pathname !== "/terminal" || url.searchParams.get("local_ui") !== "1" || url.searchParams.has("local_ui_ticket")
    || !new URLSearchParams(url.hash.slice(1)).get("local_ui_ticket")) {
    throw new Error("Invalid local launch address")
  }
  return url
}

// Keep the one-use URL in the main process until navigation. It must not be a command-line argument.
export async function machineAddress(): Promise<URL> {
  const binary = process.env.CHARIOX_KERNEL_BIN || "chariox-kernel"
  const { stdout } = await promisify(execFile)(binary, ["--local-ui-ticket", "--url"], { timeout: 10_000, maxBuffer: 8192 })
  return localLaunchUrl(stdout)
}
