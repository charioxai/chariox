// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {exactCaptureError} from "./dom-geometry-guard.js"
/** What a person reads when a region capture fails: one plain sentence with the next step. The reason stays in the diagnostics. */
export function captureFailureMessage(reason:string):string {
  return reason===exactCaptureError ? reason : "Screenshot not attached. Try again; your draft is unchanged."
}
