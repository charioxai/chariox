// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { startupStyles } from "./styles/startup.js"
import { notesStyles } from "./styles/notes.js"
import { captureStyles } from "./styles/screenshot.js"
import { tokenStyles } from "./styles/tokens.js"
import { designSystemStyles } from "./styles/design-system.js"
import { extensionsStyles } from "./styles/extensions.js"
import { terminalStyles } from "./styles/terminal.js"
import { freeformStyles } from "./styles/freeform.js"
import { workflowStyles } from "./styles/workflows.js"
import { viewSurfaceStyles } from "./styles/view-surfaces.js"
import { mobileStyles } from "./styles/mobile.js"
import { appShellFitStyles } from "./styles/app-shell-fit.js"
import { providerMarkStyles } from "./styles/provider-marks.js"
import { kernelAccountStyles } from "./styles/kernel-account.js"

export const stylesheet = [
  tokenStyles,
  startupStyles,
  captureStyles,
  notesStyles,
  designSystemStyles,
  providerMarkStyles,
  kernelAccountStyles,
  extensionsStyles,
  terminalStyles,
  freeformStyles,
  workflowStyles,
  viewSurfaceStyles,
  mobileStyles,
  appShellFitStyles,
].join("")
