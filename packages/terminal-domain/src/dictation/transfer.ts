// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Moving dictation to another kernel: its settings, and the speech model. The pinned model is the same
// file on every kernel, so the target downloads it itself (checked against the same SHA-256) instead of
// receiving 57 MiB through the relay.
import type { DictationCalls } from "./kernel-dictation.js"

export interface DictationCopyResult {
  readonly settings: "copied" | "unchanged"
  /** `downloading`: the target started its download; `ready`: it already had the model; `none`: the source never downloaded one. */
  readonly model: "downloading" | "ready" | "none"
}

export async function copyDictation(from: DictationCalls, to: DictationCalls): Promise<DictationCopyResult> {
  const [source, target] = [await from.status(), await to.status()]
  // Carry only an explicit choice made for dictation on the source kernel (never an unconfigured remote service).
  const sourceService = source.configured ? source.service : null
  const targetService = target.configured ? target.service : null
  const service = sourceService !== targetService
  // The phone's language is each machine's own; only a person's choice moves.
  const languages = source.languagesChosen && (source.autoDetect !== target.autoDetect || source.languages.join() !== target.languages.join() || !target.languagesChosen)
  const settings = service || languages ? "copied" : "unchanged"
  if (languages) await to.setLanguages(source.languages, source.autoDetect)
  if (service) await to.setService(sourceService)
  // Vault values move only through account transfer; a remote choice needs its own key on the target.
  if (!source.configured || source.service !== "local") return { settings, model: "none" }
  if (target.model.state === "ready") return { settings, model: "ready" }
  if (source.model.state !== "ready") return { settings, model: "none" }
  await to.downloadModel()
  return { settings, model: "downloading" }
}
