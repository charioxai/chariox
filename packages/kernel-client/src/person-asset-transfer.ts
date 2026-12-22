import { isPersonAssetSha256 } from "./person-doc-assets.js"

// Local 1031 (docs/PROTOCOL.md, "Person assets"): the files a person document's asset references name move
// between a client and each kernel in chunks of `PERSON_ASSET_CHUNK_BYTES`, owner only (`not_owner`).

// One file is at most this large, checked where it enters a kernel (an import, the editor, an agent tool).
export const PERSON_ASSET_MAX_BYTES = 64 * 1024 * 1024
// All of the person's files on one kernel together are at most this large.
export const PERSON_ASSETS_MAX_TOTAL_BYTES = 2 * 1024 * 1024 * 1024
export const PERSON_ASSET_CHUNK_BYTES = 512 * 1024

// Error codes of ReadPersonAsset and WritePersonAsset, besides `not_owner`. Each message names what to do next;
// `too_large` names the file's size and `full` the total.
export const PERSON_ASSET_ERRORS = {
  invalid: "person_asset_invalid",
  notFound: "person_asset_not_found",
  tooLarge: "person_asset_too_large",
  full: "person_assets_full",
  chunkTooLarge: "person_asset_chunk_too_large",
  offsetMismatch: "person_asset_offset_mismatch",
  hashMismatch: "person_asset_hash_mismatch",
  storeFailed: "person_asset_store_failed",
} as const

// Up to one chunk of a file the kernel holds, from `offset`.
export function readPersonAssetRequest(sha256: string, offset: number) {
  return { ReadPersonAsset: { sha256, offset } }
}

// One chunk of an upload of the file `sha256` of `size` bytes, at `offset`. Send the chunks in order (several may be
// in flight); a chunk the kernel already has changes nothing, so an interrupted upload continues at the answer's
// `received`. The kernel keeps the file when its last chunk lands and its bytes hash to `sha256`.
export function writePersonAssetRequest(sha256: string, size: number, offset: number, dataBase64: string) {
  return { WritePersonAsset: { sha256, size, offset, data_base64: dataBase64 } }
}

export interface PersonAssetChunk {
  readonly sha256: string
  readonly offset: number
  readonly dataBase64: string
  // The whole file's size.
  readonly size: number
  // Set on the file's last chunk.
  readonly eof: boolean
}

export interface PersonAssetWritten {
  readonly sha256: string
  // The bytes the kernel has of the upload; the next chunk starts here.
  readonly received: number
  // The file is kept (its hash checked), also when it already was.
  readonly complete: boolean
}

const isCount = (value: unknown): value is number => Number.isSafeInteger(value) && (value as number) >= 0

// The fields of a `PersonAssetChunk` answer, checked.
export function readPersonAssetChunk(answer: unknown): PersonAssetChunk {
  if (typeof answer !== "object" || answer === null || Array.isArray(answer)) throw new Error("PersonAssetChunk is an object")
  const { sha256, offset, data_base64: dataBase64, size, eof } = answer as Record<string, unknown>
  if (!isPersonAssetSha256(sha256)) throw new Error("PersonAssetChunk.sha256 is a sha256")
  if (!isCount(offset) || !isCount(size) || size > PERSON_ASSET_MAX_BYTES || offset > size || typeof eof !== "boolean" || typeof dataBase64 !== "string") {
    throw new Error("PersonAssetChunk has offset, data_base64, size and eof")
  }
  return { sha256, offset, dataBase64, size, eof }
}

// The fields of a `PersonAssetWritten` answer, checked.
export function readPersonAssetWritten(answer: unknown): PersonAssetWritten {
  if (typeof answer !== "object" || answer === null || Array.isArray(answer)) throw new Error("PersonAssetWritten is an object")
  const { sha256, received, complete } = answer as Record<string, unknown>
  if (!isPersonAssetSha256(sha256)) throw new Error("PersonAssetWritten.sha256 is a sha256")
  if (!isCount(received) || received > PERSON_ASSET_MAX_BYTES || typeof complete !== "boolean") {
    throw new Error("PersonAssetWritten has received and complete")
  }
  return { sha256, received, complete }
}
