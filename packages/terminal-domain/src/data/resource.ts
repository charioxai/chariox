// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A resource is one kernel- or Cloud-backed value a window shows. It is declared once (data/resources.ts) with the rules that make it safe to
// remember: what may be stored, how new data merges into what is shown, how big a record may be.

/** `person`: one value per signed-in person, kept by this client and the person's own kernels (the person document). */
export type ResourceScope = "cloud" | "kernel" | "room" | "project" | "person"
/**
 * `kernel-poll`: the kernel has no change feed for this value, so its reader asks again, only while the value is open and the page is visible.
 * `cloud-poll`: the same for a Cloud value.
 * `client-copy`: the client keeps its own copy, merged from every kernel it syncs with; the revision is that copy's local sequence.
 */
export type ResourceRevisionSource = "kernel-feed" | "kernel-request" | "kernel-poll" | "session-events" | "cloud-directory" | "cloud-events" | "cloud-poll" | "client-copy"

export interface ParamsCodec<P> { encode(params: P): string }
export const noParams: ParamsCodec<undefined> = { encode: () => "" }
export const pathParams: ParamsCodec<{ readonly path: string }> = { encode: params => JSON.stringify([params.path]) }
export const roomParams: ParamsCodec<{ readonly roomId: string }> = { encode: params => JSON.stringify([params.roomId]) }
export const installationParams: ParamsCodec<{ readonly installationId: string }> = { encode: params => JSON.stringify([params.installationId]) }

/** What the layer knows of a resource without reading its values: everything the registry declares except the decoder. */
export interface ResourceRegistration<P> {
  /** Stable name, used in storage, the drill and the inventory in docs/CLIENT_DATA_PLANE.md. */
  readonly name: string
  readonly scope: ResourceScope
  readonly params: ParamsCodec<P>
  readonly cache: "persist" | "memory"
  /** A record whose serialized data is larger is kept in memory and not stored. */
  readonly maxBytes: number
  /** At most this many records of the resource are kept, the least recently written going first (Room views: 30 Rooms). */
  readonly limit?: number
  /** Version of the stored shape; a record of another version reads as absent. */
  readonly schema: number
  readonly revision: ResourceRevisionSource
  /** Name on the kernel resource subscription, or null when a Cloud source gives the revision. */
  readonly feed: string | null
  /** The remembered copy leaves out live parts (an Inbox's questions), so it is not the revision it was stored under: a new page names no
   *  revision and the kernel answers with a snapshot. */
  readonly partialWhenRemembered?: true
  /** The windows that show it (the drill and the registry test check them against the window registry). */
  readonly owners: readonly string[]
}

/** How the layer reads a resource's values: what may be kept and how new data folds into what is shown. */
export interface ResourceDecoder<T> {
  /** What may be stored: an allowlist that drops every other field, or `undefined` for a value that must not be remembered at all. */
  sanitize(value: unknown): T | undefined
  /** Optional projection applied before writing a `persist` resource to browser storage (e.g. keep SMS notices memory-only). */
  persistData?(data: T): T
  /** Folds new data into what is shown: same identities, same order, changed fields updated, new items appended. */
  merge(previous: T | undefined, next: T): T
}

export interface ResourceDefinition<T, P> extends ResourceRegistration<P>, ResourceDecoder<T> {}

/** A resource only windows show (docs/CLIENT_DATA_PLANE.md 4.6): its decoder is not in the first-paint bundle. */
export interface WindowResourceDefinition<T, P> extends ResourceRegistration<P> {
  /** Imports the decoder; the window that shows the resource awaits it before its first read. */
  decoder(): Promise<ResourceDecoder<T>>
}

/** The decoder of a window resource: loaded once, on the first `load`, and kept for the page. */
export interface WindowDecoder {
  load(): Promise<void>
  loaded(): boolean
  /** Calls the listener once the decoder is in, whoever started the load; returns the function that stops listening. */
  onLoaded(listener: () => void): () => void
}

export interface Resource<T, P> extends ResourceDefinition<T, P> {
  readonly kind: "resource"
  /** Null when the decoder is in the first-paint bundle; `sanitize`, `persistData` and `merge` of a window resource fail until it loaded. */
  readonly windowDecoder: WindowDecoder | null
}

export interface WindowResource<T, P> extends Resource<T, P> { readonly windowDecoder: WindowDecoder }

// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type AnyResource = Resource<any, any>

function checked<D extends ResourceRegistration<unknown>>(definition: D): D {
  if (!/^[a-z]+(\.[a-z_]+|_[a-z]+)*$/.test(definition.name)) throw new Error(`Resource name ${definition.name} is not a stable lower-case name`)
  if (definition.owners.length === 0) throw new Error(`Resource ${definition.name} names no window that shows it`)
  if (!(definition.maxBytes > 0)) throw new Error(`Resource ${definition.name} needs a size cap`)
  return definition
}

export function defineResource<T, P>(definition: ResourceDefinition<T, P>): Resource<T, P> {
  return { ...checked(definition), kind: "resource", windowDecoder: null }
}

export function defineWindowResource<T, P>(definition: WindowResourceDefinition<T, P>): WindowResource<T, P> {
  const { decoder: importDecoder, ...registration } = checked(definition)
  let decoder: ResourceDecoder<T> | null = null
  let loading: Promise<void> | null = null
  const loadedListeners = new Set<() => void>()
  const decoded = (): ResourceDecoder<T> => {
    if (decoder) return decoder
    throw new Error(`The decoder of ${definition.name} has not loaded: a window awaits decodeWindowResources() before it reads the resource.`)
  }
  return {
    ...registration,
    kind: "resource",
    sanitize: value => decoded().sanitize(value),
    persistData: data => decoded().persistData?.(data) ?? data,
    merge: (previous, next) => decoded().merge(previous, next),
    windowDecoder: {
      // A failed import is forgotten, so the next use asks again.
      load: () => loading ??= importDecoder().then(loaded => {
        decoder = loaded
        for (const listener of [...loadedListeners]) listener()
      }, (error: unknown) => { loading = null; throw error }),
      loaded: () => decoder !== null,
      onLoaded: listener => { loadedListeners.add(listener); return () => { loadedListeners.delete(listener) } },
    },
  }
}

/** What a window gets: nothing yet (the first visit on this browser), or data, possibly remembered from an earlier visit. */
export type ResourceView<T> =
  | { readonly state: "never-loaded" }
  | { readonly state: "data"; readonly data: T; readonly fresh: boolean }

export const neverLoaded: ResourceView<never> = { state: "never-loaded" }
