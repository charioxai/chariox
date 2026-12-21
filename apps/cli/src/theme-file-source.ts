import os from "node:os"
import path from "node:path"
import { readdir } from "node:fs/promises"

export type ThemeLoadWarning = {
  path: string
  message: string
}

export type ThemeLoadOptions = {
  workspace?: string | null
  directories?: string[]
  onWarning?: (warning: ThemeLoadWarning) => void
}

function sanitizeDirPath(value?: string | null): string | null {
  if (typeof value !== "string") return null
  const trimmed = value.trim()
  if (trimmed.length === 0 || trimmed.includes("\0")) return null
  return trimmed
}

export function themeDirectories(workspace?: string | null) {
  const directories = [path.join(configRoot(), "themes")]
  const safeWorkspace = sanitizeDirPath(workspace)
  if (safeWorkspace) {
    directories.push(path.join(safeWorkspace, ".chariox", "themes"))
  }
  return directories
}

export async function themeFiles(directory: string) {
  if (!sanitizeDirPath(directory)) {
    return []
  }
  try {
    return (await readdir(directory, { withFileTypes: true }))
      .filter((entry) => entry.isFile() && entry.name.endsWith(".json"))
      .map((entry) => path.join(directory, entry.name))
      .sort((a, b) => a.localeCompare(b))
  } catch {
    return []
  }
}

function configRoot() {
  const xdg = sanitizeDirPath(process.env.XDG_CONFIG_HOME)
  if (xdg) {
    return path.join(xdg, "chariox")
  }
  return path.join(os.homedir(), ".chariox")
}
