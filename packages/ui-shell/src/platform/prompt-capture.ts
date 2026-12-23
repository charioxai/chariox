// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { mountScreenshotCapture, startScreenshotCapture } from "../screenshot/overlay.js"
import type { openScreenshotEditor } from "../screenshot/editor/dialog.js"
import { originalImage } from "../screenshot/editor/version.js"
export type PromptCaptureHost = { readonly mount: typeof mountScreenshotCapture; readonly start: typeof startScreenshotCapture; readonly edit: typeof openScreenshotEditor; readonly original: typeof originalImage }
/** The same product capture overlay and picture editor used by the classic Prompt bar; the editor loads when a picture is first edited. */
export const promptCaptureHost: PromptCaptureHost = { mount: mountScreenshotCapture, start: startScreenshotCapture, edit: (...args) => import("../screenshot/editor/dialog.js").then(({ openScreenshotEditor }) => openScreenshotEditor(...args)), original: originalImage }
