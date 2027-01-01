// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Arrangement and presentation state is private to the user and lives on the
// client: the browser now, the desktop app's own storage later. Every value is
// read through its key, so stored text is checked once, where it enters.

/** One value the client keeps. Stored text that `parse` rejects reads as absent. */
export interface ClientStorageKey<T> {
  readonly name: string
  /**
   * Each tab keeps its own value across a reload; the client's value is the one written last in any tab and only starts a newly
   * opened tab. What a tab found when it opened, also nothing, is its own from then on: another tab never changes it.
   * `"only"` is never shared: no other tab reads it, and neither a new tab nor a duplicate of this one starts with it.
   */
  readonly perTab?: true | "only"
  parse(stored: string): T | undefined
  serialize(value: T): string
}

/** `unavailable`: the storage itself cannot be reached (a private or hardened browser mode), so no write can succeed; a full storage is not unavailable. */
export type ClientStorageWrite =
  | { readonly saved: true }
  | { readonly saved: false; readonly reason: string; readonly unavailable?: true }

export interface ClientStorage {
  read<T>(key: ClientStorageKey<T>): T | undefined
  write<T>(key: ClientStorageKey<T>, value: T): ClientStorageWrite
}

/** A key whose value is one of a fixed set of names. */
export function clientStorageChoiceKey<const V extends string>(name: string, choices: readonly V[]): ClientStorageKey<V> {
  return {
    name,
    parse: stored => choices.find(choice => choice === stored),
    serialize: value => value,
  }
}
