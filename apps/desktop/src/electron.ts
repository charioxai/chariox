// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { app, BrowserWindow, dialog, Menu, session, shell, type MenuItemConstructorOptions, type WebContents } from "electron"
import {
  buildContextMenuSpec,
  buildElectronMenuSpec,
  createElectronSecurityPolicy,
  isBenignLoadAbort,
  parseElectronLaunchOptions,
  resolveActivateMode,
  resolveElectronLaunchTarget,
  shouldRecoverLocalReload,
  type ElectronMenuAction,
  type ElectronMenuItemSpec,
  type ElectronSecurityPolicy,
} from "./electron-policy.js"
import { machineAddress } from "./local-launch.js"

const WINDOW_WEB_PREFERENCES = {
  sandbox: true,
  contextIsolation: true,
  nodeIntegration: false,
} as const

function toElectronMenuItem(
  item: ElectronMenuItemSpec,
  actions?: Readonly<Record<ElectronMenuAction, () => void>>,
): MenuItemConstructorOptions {
  if ("type" in item) return { type: item.type }
  if ("role" in item) return { role: item.role }
  const click = actions?.[item.action]
  return click ? { label: item.label, click } : { label: item.label }
}

function guardWebContents(
  contents: WebContents,
  policy: ElectronSecurityPolicy,
  hooks: { readonly recoverLocalReload: (target: WebContents) => Promise<void> },
): void {
  const guard = policy.createWebContentsGuard()
  let retriedLocalReload = false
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
  contents.on("did-finish-load", () => {
    retriedLocalReload = false
  })
  contents.on("did-fail-load", (_event, errorCode, _errorDescription, validatedUrl, isMainFrame) => {
    if (!shouldRecoverLocalReload({
      isMainFrame,
      errorCode,
      validatedUrl,
      localOrigin: policy.getLocalOrigin(),
      alreadyRetried: retriedLocalReload,
    })) {
      return
    }
    retriedLocalReload = true
    void hooks.recoverLocalReload(contents).catch(() => {})
  })
  contents.on("context-menu", (_event, params) => {
    const spec = buildContextMenuSpec({
      isEditable: params.isEditable,
      selectionText: params.selectionText,
    })
    if (spec.length === 0) return
    Menu.buildFromTemplate(spec.map(item => toElectronMenuItem(item))).popup()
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

function installApplicationMenu(actions: Readonly<Record<ElectronMenuAction, () => void>>): void {
  const template: MenuItemConstructorOptions[] = buildElectronMenuSpec(process.platform, app.name).map(menu => ({
    label: menu.label,
    submenu: menu.submenu.map(item => toElectronMenuItem(item, actions)),
  }))
  Menu.setApplicationMenu(Menu.buildFromTemplate(template))
}

async function startDesktopApp(): Promise<void> {
  const launchOptions = parseElectronLaunchOptions(process.argv.slice(1), process.env)
  const target = await resolveElectronLaunchTarget(launchOptions, machineAddress)
  let lastSurfaceMode: "local" | "cloud" = target.mode
  const policy = createElectronSecurityPolicy({
    localOrigin: target.localOrigin,
    controlPlaneOrigin: target.controlPlaneOrigin,
  })

  installSessionPermissionGuards(policy)
  app.on("web-contents-created", (_event, contents) => {
    guardWebContents(contents, policy, {
      recoverLocalReload: async targetContents => {
        const freshUrl = await machineAddress()
        policy.setLocalOrigin(freshUrl.origin)
        if (!targetContents.isDestroyed()) {
          await targetContents.loadURL(freshUrl.href).catch(error => {
            if (!isBenignLoadAbort(error)) throw error
          })
        }
      },
    })
  })

  const revealWindow = (win: BrowserWindow): void => {
    if (win.isMinimized()) win.restore()
    if (!win.isVisible()) win.show()
    win.focus()
  }

  const openUrlInWindow = async (url: URL): Promise<BrowserWindow> => {
    const existing = BrowserWindow.getFocusedWindow() ?? BrowserWindow.getAllWindows()[0]
    const win = existing ?? createCharioxWindow()
    try {
      await win.loadURL(url.href)
    } catch (error) {
      if (!isBenignLoadAbort(error)) {
        if (!existing && !win.isDestroyed()) win.destroy()
        throw error
      }
    }
    revealWindow(win)
    return win
  }

  const openLocal = async (): Promise<void> => {
    try {
      const localUrl = await machineAddress()
      policy.setLocalOrigin(localUrl.origin)
      await openUrlInWindow(localUrl)
      lastSurfaceMode = "local"
    } catch {
      dialog.showErrorBox("Cannot open local machine", "Start Chariox on this machine with the local interface enabled, then try again.")
    }
  }

  const openCloud = async (): Promise<void> => {
    try {
      await openUrlInWindow(launchOptions.controlPlaneUrl)
      lastSurfaceMode = "cloud"
    } catch {
      dialog.showErrorBox("Cannot open Chariox Cloud", "Check your network connection and Chariox Cloud address, then try again.")
    }
  }

  installApplicationMenu({
    openLocal: () => { void openLocal() },
    openCloud: () => { void openCloud() },
  })

  app.on("activate", () => {
    const existing = BrowserWindow.getAllWindows()[0]
    if (existing) {
      revealWindow(existing)
      return
    }
    const mode = resolveActivateMode(lastSurfaceMode, launchOptions.mode)
    void resolveElectronLaunchTarget({ ...launchOptions, mode }, machineAddress)
      .then(async next => {
        if (next.localOrigin) policy.setLocalOrigin(next.localOrigin)
        await openUrlInWindow(next.url)
        lastSurfaceMode = next.mode
      })
      .catch(() => {
        if (launchOptions.mode === "local") {
          dialog.showErrorBox("Cannot open local machine", "Start Chariox on this machine with the local interface enabled, then try again.")
        } else {
          void openCloud()
        }
      })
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
