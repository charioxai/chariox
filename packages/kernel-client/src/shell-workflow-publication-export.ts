import { lstat, mkdir, realpath, writeFile } from "node:fs/promises"
import { dirname, isAbsolute, relative, resolve as resolvePath, sep } from "node:path"

import type { WorkflowPublicationPackageFile } from "./kernel-types.js"

export async function writeWorkflowPublicationExportPackage(
  outputRoot: string,
  packageFiles: readonly WorkflowPublicationPackageFile[],
): Promise<string[]> {
  const resolvedRoot = resolvePath(outputRoot)
  await mkdir(resolvedRoot, { recursive: true })
  const realRoot = await realpath(resolvedRoot)
  const paths: string[] = []
  const seen = new Set<string>()
  for (const file of packageFiles) {
    const relativePath = safePackagePath(file.path)
    if (seen.has(relativePath)) {
      throw new Error(`workflow trigger package contains duplicate path ${relativePath}`)
    }
    seen.add(relativePath)
    const filePath = resolvePath(resolvedRoot, relativePath)
    if (!filePath.startsWith(`${resolvedRoot}${sep}`)) {
      throw new Error(`workflow trigger package path escapes output directory: ${relativePath}`)
    }
    const parentDir = dirname(filePath)
    await mkdir(parentDir, { recursive: true })
    const realParent = await realpath(parentDir)
    const parentRel = relative(realRoot, realParent)
    if (isAbsolute(parentRel) || parentRel === ".." || parentRel.startsWith(`..${sep}`)) {
      throw new Error(`workflow trigger package path escapes output directory: ${relativePath}`)
    }
    const existing = await lstat(filePath).catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") return null
      throw error
    })
    if (existing?.isSymbolicLink()) {
      throw new Error(`workflow trigger package path escapes output directory: ${relativePath}`)
    }
    await writeFile(filePath, decodeBase64(file.content_base64), {
      mode: file.executable ? 0o755 : 0o644,
    })
    paths.push(filePath)
  }
  return paths
}

function safePackagePath(value: string): string {
  if (
    typeof value !== "string"
    || !value
    || value.startsWith("/")
    || value.includes("\\")
    || value.includes("\0")
    || value.split("/").some((segment) => !segment || segment === "." || segment === "..")
  ) {
    throw new Error(`workflow trigger package contains unsafe path ${String(value)}`)
  }
  return value
}

function decodeBase64(value: string): Buffer {
  if (typeof value !== "string") {
    throw new Error("workflow trigger package file is not valid base64")
  }
  const normalized = value.replace(/\s+/g, "")
  const decoded = Buffer.from(normalized, "base64")
  if (!normalized || decoded.toString("base64").replace(/=+$/, "") !== normalized.replace(/=+$/, "")) {
    throw new Error("workflow trigger package file is not valid base64")
  }
  return decoded
}
