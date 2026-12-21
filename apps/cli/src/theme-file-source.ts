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

function isUsableDirPath(value?: string | null): value is string {
  return typeof value === "string" && value.trim().length > 0 && !value.includes("\0")
}

export function themeDirectories(workspace?: string | null) {
  const directories = [path.join(configRoot(), "themes")]
  if (isUsableDirPath(workspace)) {
    directories.push(path.join(workspace, ".chariox", "themes"))
  }
  return directories
}

export async function themeFiles(directory: string) {
  if (!isUsableDirPath(directory)) {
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
  const rawXdg = process.env.XDG_CONFIG_HOME
  if (isUsableDirPath(rawXdg)) {
    return path.join(rawXdg.trim(), "chariox")
  }
  return path.join(os.homedir(), ".chariox")
}
