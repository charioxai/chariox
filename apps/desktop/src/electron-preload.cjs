// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Sandboxed main-frame-only bridge for native Electron window full screen (Row 2467).
// Never exposes Node/Electron internals or runs in subframes/srcdoc App views; the main
// process also enforces origin + main-frame permission fencing on every IPC call.
"use strict"

const { contextBridge, ipcRenderer } = require("electron")

const GET_CHANNEL = "chariox:desktop-fullscreen:get"
const SET_CHANNEL = "chariox:desktop-fullscreen:set"
const CHANGED_CHANNEL = "chariox:desktop-fullscreen:changed"

if (process.isMainFrame) {
  contextBridge.exposeInMainWorld(
    "__charioxDesktopFullscreen",
    Object.freeze({
      active: () => ipcRenderer.invoke(GET_CHANNEL).then(Boolean),
      change: wanted => ipcRenderer.invoke(SET_CHANNEL, Boolean(wanted)).then(Boolean),
      subscribe: listener => {
        if (typeof listener !== "function") return () => {}
        const onChanged = (_event, active) => { listener(Boolean(active)) }
        ipcRenderer.on(CHANGED_CHANNEL, onChanged)
        return () => { ipcRenderer.removeListener(CHANGED_CHANNEL, onChanged) }
      },
    }),
  )
}
