// SPDX-License-Identifier: AGPL-3.0-only
import { app, BrowserWindow, dialog, Menu, session, shell, type MenuItemConstructorOptions, type WebContents } from "electron"
import {
  createElectronSecurityPolicy,
  parseElectronLaunchOptions,
  resolveElectronLaunchTarget,
  type ElectronSecurityPolicy,
} from "./electron-policy.js"
import { machineAddress } from "./local-launch.js"

const WINDOW_WEB_PREFERENCES = {
  sandbox: true,
  contextIsolation: true,
  nodeIntegration: false,
} as const

function guardWebContents(contents: WebContents, policy: ElectronSecurityPolicy): void {
  const guard = policy.createWebContentsGuard()
  // Electron never embeds a general-purpose browser or <webview>; Room browser tabs render
  // the shared kernel browser feed inside @chariox/ui identically to web and phone.
  contents.on("will-attach-webview", event => {
    event.preventDefault()
  })
  contents.on("will-redirect", (event, nextUrl) => {
    if (!event.isMainFrame) return
    if (guard.onWillRedirect(contents.getURL(), nextUrl) !== "allow") {
      event.preventDefault()
    }
  })
  contents.on("will-navigate", (event, nextUrl) => {
    const decision = guard.onWillNavigate(contents.getURL(), nextUrl)
    if (decision === "allow") return
    event.preventDefault()
    if (decision === "open-external") {
      void shell.openExternal(nextUrl)
    }
  })
  contents.on("did-navigate", (_event, url) => {
    guard.onDidNavigate(url)
  })
  contents.setWindowOpenHandler(({ url }) => {
    const decision = guard.onWindowOpen(url)
    if (decision === "allow-app-window") {
      return {
        action: "allow",
        overrideBrowserWindowOptions: {
          width: 1280,
          height: 840,
          title: "Chariox",
          webPreferences: { ...WINDOW_WEB_PREFERENCES },
        },
      }
    }
    if (decision === "open-external") {
      void shell.openExternal(url)
    }
    return { action: "deny" }
  })
}

function installSessionPermissionGuards(policy: ElectronSecurityPolicy): void {
  const defaultSession = session.defaultSession
  defaultSession.setPermissionRequestHandler((webContents, permission, callback, details) => {
    callback(policy.evaluatePermission(permission, details.requestingUrl, webContents.getURL()))
  })
  defaultSession.setPermissionCheckHandler((webContents, permission, requestingOrigin, details) => {
    const origin = details.securityOrigin || requestingOrigin
    const topUrl = webContents ? webContents.getURL() : null
    return policy.evaluatePermission(permission, origin, topUrl || null)
  })
  defaultSession.setDevicePermissionHandler(() => false)
}

function createCharioxWindow(): BrowserWindow {
  return new BrowserWindow({
    width: 1280,
    height: 840,
    title: "Chariox",
    show: false,
    webPreferences: { ...WINDOW_WEB_PREFERENCES },
  })
}

function installApplicationMenu(actions: {
  readonly openLocal: () => void
  readonly openCloud: () => void
}): void {
  const isMac = process.platform === "darwin"
  const template: MenuItemConstructorOptions[] = [
    ...(isMac
      ? [{
          label: app.name,
          submenu: [
            { role: "about" as const },
            { type: "separator" as const },
            { label: "Open Local Machine", click: actions.openLocal },
            { label: "Open Cloud Account", click: actions.openCloud },
            { type: "separator" as const },
            { role: "hide" as const },
            { role: "hideOthers" as const },
            { role: "unhide" as const },
            { type: "separator" as const },
            { role: "quit" as const },
          ],
        }]
      : [{
          label: "File",
          submenu: [
            { label: "Open Local Machine", click: actions.openLocal },
            { label: "Open Cloud Account", click: actions.openCloud },
            { type: "separator" as const },
            { role: "close" as const },
            { role: "quit" as const },
          ],
        }]),
    {
      label: "Edit",
      submenu: [
        { role: "undo" },
        { role: "redo" },
        { type: "separator" },
        { role: "cut" },
        { role: "copy" },
        { role: "paste" },
        { role: "selectAll" },
      ],
    },
    {
      label: "View",
      submenu: [
        { role: "reload" },
        { role: "forceReload" },
        { type: "separator" },
        { role: "resetZoom" },
        { role: "zoomIn" },
        { role: "zoomOut" },
        { type: "separator" },
        { role: "togglefullscreen" },
      ],
    },
    {
      label: "Window",
      submenu: [
        { role: "minimize" },
        { role: "zoom" },
        ...(isMac ? [{ type: "separator" as const }, { role: "front" as const }] : [{ role: "close" as const }]),
      ],
    },
  ]
  Menu.setApplicationMenu(Menu.buildFromTemplate(template))
}

async function startDesktopApp(): Promise<void> {
  const launchOptions = parseElectronLaunchOptions(process.argv.slice(1), process.env)
  const target = await resolveElectronLaunchTarget(launchOptions, machineAddress)
  const policy = createElectronSecurityPolicy({
    localOrigin: target.localOrigin,
    controlPlaneOrigin: target.controlPlaneOrigin,
  })

  installSessionPermissionGuards(policy)
  app.on("web-contents-created", (_event, contents) => {
    guardWebContents(contents, policy)
  })

  const openUrlInWindow = async (url: URL): Promise<BrowserWindow> => {
    const existing = BrowserWindow.getFocusedWindow() ?? BrowserWindow.getAllWindows()[0]
    const win = existing ?? createCharioxWindow()
    await win.loadURL(url.href)
    if (!win.isVisible()) win.show()
    return win
  }

  const openLocal = async (): Promise<void> => {
    try {
      const localUrl = await machineAddress()
      policy.setLocalOrigin(localUrl.origin)
      await openUrlInWindow(localUrl)
    } catch {
      dialog.showErrorBox("Cannot open local machine", "Start Chariox on this machine with the local interface enabled, then try again.")
    }
  }

  const openCloud = async (): Promise<void> => {
    await openUrlInWindow(launchOptions.controlPlaneUrl)
  }

  installApplicationMenu({
    openLocal: () => { void openLocal() },
    openCloud: () => { void openCloud() },
  })

  app.on("activate", () => {
    if (BrowserWindow.getAllWindows().length === 0) {
      void resolveElectronLaunchTarget(launchOptions, machineAddress)
        .then(next => {
          if (next.localOrigin) policy.setLocalOrigin(next.localOrigin)
          return openUrlInWindow(next.url)
        })
        .catch(() => {
          void openUrlInWindow(launchOptions.controlPlaneUrl)
        })
    }
  })

  await openUrlInWindow(target.url)
}

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit()
})

void app.whenReady().then(startDesktopApp).catch(() => {
  dialog.showErrorBox("Cannot open Chariox", "Start Chariox on this machine with the local interface enabled, or check your Chariox Cloud address, then reopen Desktop.")
  app.exit(1)
})
