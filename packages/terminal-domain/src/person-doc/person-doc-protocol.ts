// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person document (SyncPersonDoc, `person_doc` kernel resource, `PersonDocSynced.missing`, ReadPersonAsset, WritePersonAsset)
// arrived in local protocol 1024 (Landing 18). Only this feature needs them, so a kernel below 1024 still opens; this client just does not
// sync the document with it.
export const personDocMinimumProtocolVersion = 1024

export function supportsPersonDoc(protocol: number | null | undefined): boolean {
  return typeof protocol === "number" && Number.isInteger(protocol) && protocol >= personDocMinimumProtocolVersion
}
