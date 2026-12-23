// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The client carries the person's files to every kernel of the person that lacks one (local 1031): after each `PersonDocSynced` it uploads
// every hash in `missing`, from this browser's store, or first read from another of the person's kernels into it. Kernels never talk to
// each other; a file goes kernel → this client → kernel. A kernel that refuses with `not_owner` is handed back to the document carrier,
// which leaves it alone for the rest of the page. Failures are background ones (UI rule 1): logged, and tried again later.
import { PERSON_ASSET_ERRORS, PERSON_DOC_NOT_OWNER } from "@chariox/kernel-client/person-doc"

import type { KernelId } from "../platform/kernel-link.js"
import { personAssetSha256, readPersonAssetFrom, uploadPersonAsset, type SendToKernel } from "./person-asset-moves.js"

/** The signed-in person's files in this browser; undefined/ignored when nobody is signed in. */
export interface CarriedFiles {
  read(sha256: string): Promise<Uint8Array<ArrayBuffer> | undefined>
  write(sha256: string, bytes: Uint8Array<ArrayBuffer>): Promise<void>
  delete(sha256: string): Promise<void>
}

export interface PersonAssetCarrier {
  /** A kernel's `PersonDocSynced.missing`: what it lacks now. */
  missing(kernel: KernelId, hashes: readonly string[]): void
  /** The kernel's link went, or it is not the person's. */
  dropped(kernel: KernelId): void
  /** The file from this browser's store, or read from one of the person's linked kernels into it; null when none has it. */
  bytes(sha256: string): Promise<Uint8Array<ArrayBuffer> | null>
  close(): void
}

const retryDelaysMs = [1_000, 2_000, 5_000, 10_000, 30_000]

interface KernelFiles {
  /** The hashes the kernel named missing last, less the ones uploaded to it since. */
  missing: readonly string[]
  running: boolean
  again: boolean
  failures: number
  cancelRetry: (() => void) | null
}

/** Why a file was not obtained: nobody holds it (wait for a kernel that does), or a read failed (try again). */
type Obtained = { readonly bytes: Uint8Array<ArrayBuffer> } | { readonly bytes: null; readonly retry: boolean }

const codeOf = (error: unknown) => (error as { readonly code?: unknown } | null)?.code

export function startPersonAssetCarrier(options: {
  readonly send: SendToKernel
  /** The person's kernels this page links to now: the ones that answered `PersonDocSynced`. */
  readonly sources: () => readonly KernelId[]
  /** The kernel answered `not_owner`: it is not the person's. */
  readonly notOwner: (kernel: KernelId) => void
  readonly files: CarriedFiles
  readonly schedule: (run: () => void, delayMs: number) => () => void
  readonly report: (message: string, error?: unknown) => void
}): PersonAssetCarrier {
  const { send, files, report } = options
  const kernels = new Map<KernelId, KernelFiles>()
  /** One read per file at a time, whichever kernel (or the editor) needs it. */
  const obtaining = new Map<string, Promise<Obtained>>()
  let closed = false

  /** This browser's copy, checked: a copy that does not hash to its name (a broken page wrote it) is dropped and read again. */
  const held = async (sha256: string): Promise<Uint8Array<ArrayBuffer> | undefined> => {
    const bytes = await files.read(sha256)
    if (bytes === undefined || await personAssetSha256(bytes) === sha256) return bytes
    report(`this browser's copy of ${sha256} does not hash to it; it is dropped and read again`)
    await files.delete(sha256)
    return undefined
  }

  const readFromKernels = async (sha256: string): Promise<Obtained> => {
    let retry = false
    // A kernel that named the file missing does not have it.
    for (const kernel of options.sources().filter(source => !kernels.get(source)?.missing.includes(sha256))) {
      try {
        const bytes = await readPersonAssetFrom(send, kernel, sha256)
        await files.write(sha256, bytes)
        return { bytes }
      } catch (error) {
        const code = codeOf(error)
        if (code === PERSON_ASSET_ERRORS.notFound) continue
        if (code === PERSON_DOC_NOT_OWNER) { options.notOwner(kernel); continue }
        retry = true
        report(`${sha256} was not read from kernel ${kernel}`, error)
      }
    }
    return { bytes: null, retry }
  }

  const obtain = (sha256: string): Promise<Obtained> => {
    const running = obtaining.get(sha256)
    if (running) return running
    const next = (async (): Promise<Obtained> => {
      const bytes = await held(sha256)
      return bytes ? { bytes } : readFromKernels(sha256)
    })().finally(() => { obtaining.delete(sha256) })
    obtaining.set(sha256, next)
    return next
  }

  const upload = async (kernel: KernelId): Promise<void> => {
    const state = kernels.get(kernel)
    if (!state || closed) return
    if (state.running) { state.again = true; return }
    state.running = true
    state.cancelRetry?.(); state.cancelRetry = null
    let failed = false
    try {
      for (const sha256 of state.missing) {
        if (kernels.get(kernel) !== state) return
        let obtained: Obtained
        try { obtained = await obtain(sha256) } catch (error) { failed = true; report(`${sha256} was not read from this browser`, error); continue }
        if (obtained.bytes === null) {
          failed ||= obtained.retry
          if (!obtained.retry) report(`no kernel this page links to holds ${sha256}; kernel ${kernel} gets it when one does`)
          continue
        }
        try {
          await uploadPersonAsset(send, kernel, sha256, obtained.bytes)
          state.missing = state.missing.filter(hash => hash !== sha256)
        } catch (error) {
          if (codeOf(error) === PERSON_DOC_NOT_OWNER) { options.notOwner(kernel); return }
          failed = true
          report(`${sha256} was not uploaded to kernel ${kernel}`, error)
        }
      }
    } finally {
      state.running = false
      if (kernels.get(kernel) === state && !closed) {
        if (state.again) { state.again = false; void upload(kernel) }
        else if (failed) state.cancelRetry = options.schedule(() => { state.cancelRetry = null; void upload(kernel) }, retryDelaysMs[Math.min(state.failures++, retryDelaysMs.length - 1)]!)
        else state.failures = 0
      }
    }
  }

  return {
    missing(kernel, hashes) {
      if (closed) return
      const state = kernels.get(kernel) ?? { missing: [], running: false, again: false, failures: 0, cancelRetry: null }
      kernels.set(kernel, state)
      state.missing = hashes
      if (hashes.length > 0) void upload(kernel)
      // The kernel that just synced may hold what another one waits for.
      for (const [other, waiting] of kernels) if (other !== kernel && waiting.missing.length > 0 && waiting.cancelRetry === null) void upload(other)
    },
    dropped(kernel) {
      kernels.get(kernel)?.cancelRetry?.()
      kernels.delete(kernel)
    },
    async bytes(sha256) {
      try {
        const obtained = await obtain(sha256)
        if (obtained.bytes === null) report(`no kernel this page links to holds ${sha256}`)
        return obtained.bytes
      } catch (error) {
        report(`${sha256} was not read from this browser`, error)
        return null
      }
    },
    close() {
      closed = true
      for (const state of kernels.values()) state.cancelRetry?.()
      kernels.clear()
    },
  }
}
