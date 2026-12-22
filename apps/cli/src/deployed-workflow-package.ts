import { createHash } from "node:crypto"
import { constants as fsConstants } from "node:fs"
import { open, readdir } from "node:fs/promises"
import { basename, join, relative, resolve, sep } from "node:path"
import { gzipSync } from "node:zlib"

import { pack } from "tar-stream"

import type { WorkflowPublicationDeploymentContract } from "@chariox/kernel-client/workflow-publication-deployment-contract"
import { workflowPublicationPackageDigest } from "@chariox/kernel-client/workflow-publication-package-digest"
import { readPublicationPackageMetadata } from "./publication-deployment-api.js"

const maxArchiveBytes = 64 * 1024 * 1024
const maxFileBytes = 64 * 1024 * 1024
const maxFileCount = 2_048
const maxUncompressedBytes = 128 * 1024 * 1024
const maxDirectoryDepth = 64

interface PackageFile {
  readonly path: string
  readonly content: Buffer
  readonly executable: boolean
}

export interface PreparedPublicationReleasePackage {
  readonly packageId: string
  readonly packageDigest: string
  readonly packageVersion: 4
  readonly contractVersion: 1
  readonly contract: WorkflowPublicationDeploymentContract
  readonly artifact: {
    readonly filename: string
    readonly byteSize: number
    readonly sha256: string
    readonly archiveBase64: string
  }
}

export async function preparePublicationReleasePackage(
  packagePath: string,
): Promise<PreparedPublicationReleasePackage> {
  const metadata = await readPublicationPackageMetadata(packagePath)
  if (metadata.packageVersion !== 4 || !metadata.deploymentContract) {
    throw new Error("deployed workflow releases require a package v4 deployment contract")
  }
  if (requestsPersistentPatch(metadata.agentApp)) {
    throw new Error("Persistent patches are not available for managed Cloud deployments.")
  }
  const files = await packageFiles(metadata.packageRoot)
  const packageId = workflowPublicationPackageDigest(
    files.filter((file) => file.path !== "deployment-contract.json"),
  )
  if (
    metadata.deploymentContract.package_id !== packageId
    || metadata.deploymentContract.artifact.content_digest !== packageId
  ) {
    throw new Error("publication package contents do not match the deployment contract package ID")
  }
  const archive = gzipSync(await tarArchive(files))
  if (archive.byteLength > maxArchiveBytes) {
    throw new Error(`publication package archive exceeds ${maxArchiveBytes} bytes`)
  }
  return {
    packageId,
    packageDigest: workflowPublicationPackageDigest(files),
    packageVersion: 4,
    contractVersion: 1,
    contract: metadata.deploymentContract,
    artifact: {
      filename: `${safeFilename(metadata.publicationAlias ?? metadata.publicationId)}.tar.gz`,
      byteSize: archive.byteLength,
      sha256: sha256(archive),
      archiveBase64: archive.toString("base64"),
    },
  }
}

async function packageFiles(root: string): Promise<PackageFile[]> {
  const files: PackageFile[] = []
  const budget = { bytes: 0 }
  await collectPackageFiles(resolve(root), resolve(root), files, budget, 0)
  if (files.length === 0) throw new Error("publication package does not contain files")
  if (!files.some((file) => file.path === "deployment-contract.json")) {
    throw new Error("publication package is missing deployment-contract.json")
  }
  return files
}

async function collectPackageFiles(
  root: string,
  directory: string,
  files: PackageFile[],
  budget: { bytes: number },
  depth: number,
): Promise<void> {
  if (depth > maxDirectoryDepth) {
    throw new Error(`publication package directory depth exceeds ${maxDirectoryDepth}`)
  }
  const entries = await readdir(directory, { withFileTypes: true })
  for (const entry of entries) {
    const absolutePath = join(directory, entry.name)
    if (entry.isDirectory()) {
      await collectPackageFiles(root, absolutePath, files, budget, depth + 1)
      continue
    }
    const relPath = packagePath(root, absolutePath)
    if (!entry.isFile()) {
      throw new Error(`publication package entry ${relPath} must be a regular file`)
    }
    if (files.length >= maxFileCount) {
      throw new Error(`publication package contains more than ${maxFileCount} files`)
    }
    const handle = await open(absolutePath, fsConstants.O_RDONLY | fsConstants.O_NOFOLLOW | fsConstants.O_NONBLOCK)
    try {
      const fileStat = await handle.stat()
      if (!fileStat.isFile()) {
        throw new Error(`publication package entry ${relPath} must be a regular file`)
      }
      if (fileStat.size > maxFileBytes) {
        throw new Error(`publication package file ${relPath} exceeds ${maxFileBytes} bytes`)
      }
      if (budget.bytes + fileStat.size > maxUncompressedBytes) {
        throw new Error(`publication package exceeds ${maxUncompressedBytes} uncompressed bytes`)
      }
      const content = await handle.readFile()
      if (content.byteLength > maxFileBytes) {
        throw new Error(`publication package file ${relPath} exceeds ${maxFileBytes} bytes`)
      }
      budget.bytes += content.byteLength
      if (budget.bytes > maxUncompressedBytes) {
        throw new Error(`publication package exceeds ${maxUncompressedBytes} uncompressed bytes`)
      }
      files.push({
        path: relPath,
        content,
        executable: (fileStat.mode & 0o111) !== 0,
      })
    } finally {
      await handle.close()
    }
  }
}

function packagePath(root: string, absolutePath: string): string {
  const path = relative(root, absolutePath).split(sep).join("/")
  if (
    !path
    || path.startsWith("/")
    || path.includes("\\")
    || path.includes("\0")
    || path.split("/").some((segment) => !segment || segment === "." || segment === "..")
  ) {
    throw new Error(`publication package contains unsafe path ${path}`)
  }
  return path
}

async function tarArchive(files: readonly PackageFile[]): Promise<Buffer> {
  const archive = pack()
  const chunks = collectChunks(archive)
  for (const file of [...files].sort(comparePackagePaths)) {
    archive.entry({
      gid: 0,
      mode: file.executable ? 0o755 : 0o644,
      mtime: new Date(0),
      name: file.path,
      size: file.content.byteLength,
      type: "file",
      uid: 0,
    }, file.content)
  }
  archive.finalize()
  return Buffer.concat(await chunks)
}

async function collectChunks(stream: NodeJS.ReadableStream): Promise<Buffer[]> {
  const chunks: Buffer[] = []
  for await (const value of stream) {
    chunks.push(Buffer.isBuffer(value) ? value : Buffer.from(value))
  }
  return chunks
}

function comparePackagePaths(left: PackageFile, right: PackageFile): number {
  return Buffer.compare(Buffer.from(left.path), Buffer.from(right.path))
}

function sha256(value: Uint8Array): string {
  return `sha256:${createHash("sha256").update(value).digest("hex")}`
}

function safeFilename(value: string): string {
  const normalized = basename(value).trim().replace(/[^A-Za-z0-9._-]+/g, "-").replace(/^[.-]+|[.-]+$/g, "")
  return normalized || "publication-package"
}

function ownValue(record: Record<string, unknown> | null, key: string): unknown {
  return record && Object.hasOwn(record, key) ? record[key] : undefined
}

function requestsPersistentPatch(value: unknown): boolean {
  const config = objectRecord(value)
  if (!config) return false
  const persistentPatch = ownValue(config, "persistent_patch") ?? ownValue(config, "persistentPatch")
  if (persistentPatch === true || ownValue(objectRecord(persistentPatch), "enabled") === true) return true
  const routes = ownValue(config, "routes")
  if (!Array.isArray(routes)) return false
  return routes.some((candidate) => {
    const manipulation = objectRecord(ownValue(objectRecord(candidate), "manipulation"))
    const level = ownValue(manipulation, "level")
    const scope = ownValue(manipulation, "scope")
    return level === "persistent_patch"
      || level === "persistentPatch"
      || scope === "persistent"
      || scope === "deployment"
  })
}

function objectRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null
}
