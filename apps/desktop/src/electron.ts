// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { app, BrowserWindow, dialog, shell } from "electron"
import { machineAddress } from "./local-launch.js"

async function openMachine() {
  const launch = await machineAddress()
  const webPreferences = { sandbox: true, contextIsolation: true, nodeIntegration: false }
  const window = new BrowserWindow({ width: 1280, height: 840, title: "Chariox", show: false, webPreferences })
  const local = (url: string) => URL.parse(url)?.origin === launch.origin
  window.webContents.on("will-navigate", event => {
    if (!local(event.url)) event.preventDefault()
  })
  window.webContents.setWindowOpenHandler(({ url }) => {
    if (local(url)) return { action: "allow", overrideBrowserWindowOptions: { webPreferences } }
    if (URL.parse(url)?.protocol === "https:") void shell.openExternal(url)
    return { action: "deny" }
  })
  await window.loadURL(launch.href)
  window.show()
}

app.on("window-all-closed", () => app.quit())
void app.whenReady().then(openMachine).catch(() => {
  dialog.showErrorBox("Cannot open Chariox", "Start Chariox on this machine with the local interface enabled, then reopen Desktop.")
  app.exit(1)
})
