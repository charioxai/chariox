// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { randomBytes } from "node:crypto"
import { fileURLToPath } from "node:url"
import { app, BrowserWindow, ipcMain, Menu, session, shell, type MenuItemConstructorOptions, type WebContents } from "electron"
import {
  applyDesktopFullscreen,
  authorizeDesktopFullscreenSender,
  buildContextMenuSpec,
  buildElectronMenuSpec,
  buildLoadErrorDataUrl,
  createElectronSecurityPolicy,
  createLoadErrorRetryHref,
  DESKTOP_FULLSCREEN_CHANNELS,
  ELECTRON_ERR_ABORTED,
  formatBlockedNavigation,
  formatLoadErrorMessage,
  isBenignLoadAbort,
  parseElectronLaunchOptions,
  pinnedUserDataPath,
  resolveActivateMode,
  resolveElectronLaunchTarget,
  shouldRecoverLocalReload,
  type ElectronMenuAction,
  type ElectronMenuItemSpec,
  type ElectronSecurityPolicy,
  type ElectronWebContentsGuard,
} from "./electron-policy.js"
import { machineAddress } from "./local-launch.js"

// Before anything reads the profile: the app name decides this folder unless it is set here.
const userDataPath = pinnedUserDataPath(app.getPath("appData"), app.commandLine.hasSwitch("user-data-dir"))
if (userDataPath !== null) app.setPath("userData", userDataPath)
// macOS otherwise names the About panel after the bundle, which is "Electron" when run from source.
app.setAboutPanelOptions({ applicationName: app.name })

const WINDOW_WEB_PREFERENCES = {
  sandbox: true,
  contextIsolation: true,
  nodeIntegration: false,
  preload: fileURLToPath(new URL("./electron-preload.cjs", import.meta.url)),
} as const

interface ContentsLoadState {
  retryHref: string | null
  retryAction: (() => Promise<void>) | null
  managedLoadCount: number
  showingErrorPage: boolean
}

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
  hooks: {
    readonly recoverLocalReload: (target: WebContents) => Promise<void>
    readonly consumeRetryNavigation: (target: WebContents, nextUrl: string) => boolean
    readonly clearRetryOnNavigate: (target: WebContents, url: string) => void
    readonly handleUnexpectedLoadFailure: (
      target: WebContents,
      params: { readonly errorCode: number; readonly errorDescription: string; readonly validatedUrl: string },
    ) => void
    readonly handleBlockedNavigation: (
      target: WebContents,
      params: {
        readonly mode: "local" | "cloud"
        readonly text: { readonly title: string; readonly message: string; readonly detail: string }
      },
    ) => void
  },
): ElectronWebContentsGuard {
  const guard = policy.createWebContentsGuard()
  let retriedLocalReload = false
  let startedUrl = ""
  const showBlocked = (blockedUrl: string): void => {
    const text = formatBlockedNavigation({
      reason: guard.signInStopReason,
      signInOrigin: guard.activeAuthOrigin,
      blockedUrl,
    })
    const startedLocally = guard.signInStopReason === null
      && policy.getLocalOrigin() !== null
      && URL.parse(startedUrl)?.origin === policy.getLocalOrigin()
    const mode = startedLocally ? "local" : "cloud"
    // Electron is still inside the blocked navigation's event; load the error page after it.
    setImmediate(() => { hooks.handleBlockedNavigation(contents, { mode, text }) })
  }
  // Electron never embeds a general-purpose browser or <webview>; Room browser tabs render
  // the shared kernel browser feed inside @chariox/ui identically to web and phone.
  contents.on("will-attach-webview", event => {
    event.preventDefault()
  })
  contents.on("did-start-navigation", (_event, url, isInPlace, isMainFrame) => {
    if (!isMainFrame || isInPlace) return
    startedUrl = url
    guard.onDidStartNavigation(url)
  })
  contents.on("will-redirect", (event, nextUrl) => {
    if (!event.isMainFrame) return
    if (guard.onWillRedirect(contents.getURL(), nextUrl) !== "allow") {
      event.preventDefault()
      showBlocked(nextUrl)
    }
  })
  contents.on("will-navigate", (event, nextUrl) => {
    if (hooks.consumeRetryNavigation(contents, nextUrl)) {
      event.preventDefault()
      return
    }
    const decision = guard.onWillNavigate(contents.getURL(), nextUrl)
    if (decision === "allow") return
    event.preventDefault()
    if (decision === "open-external") {
      void shell.openExternal(nextUrl)
    } else if (decision === "stop-sign-in") {
      showBlocked(nextUrl)
    }
  })
  contents.on("did-navigate", (_event, url) => {
    guard.onDidNavigate(url)
    hooks.clearRetryOnNavigate(contents, url)
  })
  contents.on("did-finish-load", () => {
    retriedLocalReload = false
  })
  contents.on("did-fail-load", (_event, errorCode, errorDescription, validatedUrl, isMainFrame) => {
    if (!isMainFrame) return
    if (errorCode === ELECTRON_ERR_ABORTED) return
    if (shouldRecoverLocalReload({
      isMainFrame,
      errorCode,
      validatedUrl,
      localOrigin: policy.getLocalOrigin(),
      alreadyRetried: retriedLocalReload,
    })) {
      retriedLocalReload = true
      void hooks.recoverLocalReload(contents).catch(() => {
        hooks.handleUnexpectedLoadFailure(contents, { errorCode, errorDescription, validatedUrl })
      })
      return
    }
    hooks.handleUnexpectedLoadFailure(contents, { errorCode, errorDescription, validatedUrl })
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
    } else if (decision === "stop-sign-in") {
      showBlocked(url)
    }
    return { action: "deny" }
  })
  return guard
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
  let lastSurfaceMode: "local" | "cloud" = launchOptions.mode === "local" ? "local" : "cloud"
  const policy = createElectronSecurityPolicy({
    localOrigin: null,
    controlPlaneOrigin: launchOptions.controlPlaneUrl.origin,
  })
  const guards = new WeakMap<WebContents, ElectronWebContentsGuard>()
  const loadAppUrl = (contents: WebContents, url: URL): Promise<void> => {
    guards.get(contents)?.onAppLoad(url.href)
    return contents.loadURL(url.href)
  }
  const loadStates = new WeakMap<WebContents, ContentsLoadState>()
  const stateFor = (contents: WebContents): ContentsLoadState => {
    let state = loadStates.get(contents)
    if (!state) {
      state = { retryHref: null, retryAction: null, managedLoadCount: 0, showingErrorPage: false }
      loadStates.set(contents, state)
    }
    return state
  }

  const revealWindow = (win: BrowserWindow): void => {
    if (win.isDestroyed()) return
    if (win.isMinimized()) win.restore()
    if (!win.isVisible()) win.show()
    win.focus()
  }

  const getOrCreateWindow = (): BrowserWindow => {
    return BrowserWindow.getFocusedWindow() ?? BrowserWindow.getAllWindows()[0] ?? createCharioxWindow()
  }

  const showLoadErrorInContents = async (
    target: WebContents,
    params: {
      readonly mode: "local" | "cloud"
      readonly targetUrl?: string | null
      readonly error: unknown
      readonly text?: { readonly title: string; readonly message: string; readonly detail: string }
      readonly retry: () => Promise<void>
    },
  ): Promise<void> => {
    if (target.isDestroyed()) return
    const state = stateFor(target)
    const retryHref = createLoadErrorRetryHref(randomBytes(16).toString("hex"))
    const formatted = params.text ?? formatLoadErrorMessage(params.error, params.mode)
    const dataUrl = buildLoadErrorDataUrl({
      title: formatted.title,
      message: formatted.message,
      detail: formatted.detail,
      targetUrl: params.targetUrl ?? null,
      retryHref,
    })
    state.retryHref = retryHref
    state.retryAction = params.retry
    state.showingErrorPage = true
    state.managedLoadCount += 1
    try {
      await target.loadURL(dataUrl)
    } catch {
      // Nothing else to load if the window was destroyed mid-error.
    } finally {
      state.managedLoadCount = Math.max(0, state.managedLoadCount - 1)
    }
    const win = BrowserWindow.fromWebContents(target)
    if (win) revealWindow(win)
  }

  const openUrlInWindow = async (
    url: URL,
    mode: "local" | "cloud",
    retry: () => Promise<void>,
    targetWindow?: BrowserWindow,
  ): Promise<BrowserWindow> => {
    const win = targetWindow && !targetWindow.isDestroyed() ? targetWindow : getOrCreateWindow()
    const state = stateFor(win.webContents)
    state.retryHref = null
    state.retryAction = null
    state.showingErrorPage = false
    state.managedLoadCount += 1
    let loadError: unknown = null
    try {
      await loadAppUrl(win.webContents, url)
    } catch (error) {
      if (!isBenignLoadAbort(error)) {
        loadError = error
      }
    } finally {
      state.managedLoadCount = Math.max(0, state.managedLoadCount - 1)
    }
    if (loadError !== null) {
      await showLoadErrorInContents(win.webContents, {
        mode,
        targetUrl: url.href,
        error: loadError,
        retry,
      })
      return win
    }
    lastSurfaceMode = mode
    revealWindow(win)
    return win
  }

  const openLocal = async (targetWindow?: BrowserWindow): Promise<void> => {
    try {
      const localUrl = await machineAddress()
      policy.setLocalOrigin(localUrl.origin)
      await openUrlInWindow(localUrl, "local", () => openLocal(targetWindow), targetWindow)
    } catch (error) {
      const win = targetWindow && !targetWindow.isDestroyed() ? targetWindow : getOrCreateWindow()
      await showLoadErrorInContents(win.webContents, {
        mode: "local",
        targetUrl: null,
        error,
        retry: () => openLocal(win),
      })
    }
  }

  const openCloud = async (targetWindow?: BrowserWindow): Promise<void> => {
    await openUrlInWindow(
      launchOptions.controlPlaneUrl,
      "cloud",
      () => openCloud(targetWindow),
      targetWindow,
    )
  }

  const openInitialTarget = async (modeOverride?: "auto" | "local" | "cloud"): Promise<void> => {
    const options = modeOverride ? { ...launchOptions, mode: modeOverride } : launchOptions
    try {
      const target = await resolveElectronLaunchTarget(options, machineAddress)
      if (target.localOrigin) policy.setLocalOrigin(target.localOrigin)
      await openUrlInWindow(
        target.url,
        target.mode,
        () => (target.mode === "local" ? openLocal() : openCloud()),
      )
    } catch (error) {
      const win = getOrCreateWindow()
      const mode = options.mode === "local" ? "local" : "cloud"
      await showLoadErrorInContents(win.webContents, {
        mode,
        targetUrl: mode === "cloud" ? options.controlPlaneUrl.href : null,
        error,
        retry: () => openInitialTarget(options.mode),
      })
    }
  }

  installSessionPermissionGuards(policy)
  ipcMain.removeHandler(DESKTOP_FULLSCREEN_CHANNELS.get)
  ipcMain.handle(DESKTOP_FULLSCREEN_CHANNELS.get, event => {
    const win = BrowserWindow.fromWebContents(event.sender)
    if (!win || win.isDestroyed()) return false
    const allowed = authorizeDesktopFullscreenSender(policy, {
      isMainFrame: event.senderFrame === win.webContents.mainFrame,
      senderUrl: event.senderFrame?.url,
      topLevelUrl: win.webContents.getURL(),
    })
    if (!allowed) throw new Error("Full screen control is restricted to trusted Chariox app origins")
    return win.isFullScreen()
  })
  ipcMain.removeHandler(DESKTOP_FULLSCREEN_CHANNELS.set)
  ipcMain.handle(DESKTOP_FULLSCREEN_CHANNELS.set, async (event, wanted: unknown) => {
    const win = BrowserWindow.fromWebContents(event.sender)
    if (!win || win.isDestroyed()) throw new Error("The window is closed")
    const allowed = authorizeDesktopFullscreenSender(policy, {
      isMainFrame: event.senderFrame === win.webContents.mainFrame,
      senderUrl: event.senderFrame?.url,
      topLevelUrl: win.webContents.getURL(),
    })
    if (!allowed) throw new Error("Full screen control is restricted to trusted Chariox app origins")
    return applyDesktopFullscreen(win, Boolean(wanted))
  })
  app.on("browser-window-created", (_event, win) => {
    const notifyFullscreen = () => {
      if (win.isDestroyed() || win.webContents.isDestroyed()) return
      const url = win.webContents.getURL()
      if (!policy.evaluatePermission("fullscreen", url, url)) return
      win.webContents.send(DESKTOP_FULLSCREEN_CHANNELS.changed, win.isFullScreen())
    }
    win.on("enter-full-screen", notifyFullscreen)
    win.on("leave-full-screen", notifyFullscreen)
  })
  app.on("web-contents-created", (_event, contents) => {
    guards.set(contents, guardWebContents(contents, policy, {
      recoverLocalReload: async targetContents => {
        const freshUrl = await machineAddress()
        policy.setLocalOrigin(freshUrl.origin)
        if (!targetContents.isDestroyed()) {
          await loadAppUrl(targetContents, freshUrl).catch(error => {
            if (!isBenignLoadAbort(error)) throw error
          })
        }
      },
      consumeRetryNavigation: (targetContents, nextUrl) => {
        const state = stateFor(targetContents)
        if (!state.retryHref || !state.retryAction || nextUrl !== state.retryHref) {
          return false
        }
        const retry = state.retryAction
        state.retryHref = null
        state.retryAction = null
        state.showingErrorPage = false
        void retry()
        return true
      },
      clearRetryOnNavigate: (targetContents, url) => {
        if (url.startsWith("data:text/html")) return
        const state = stateFor(targetContents)
        state.retryHref = null
        state.retryAction = null
        state.showingErrorPage = false
      },
      handleUnexpectedLoadFailure: (targetContents, { errorCode, errorDescription, validatedUrl }) => {
        const state = stateFor(targetContents)
        if (state.managedLoadCount > 0 || state.showingErrorPage || validatedUrl.startsWith("data:")) return
        const parsed = URL.parse(validatedUrl)
        const isLocal = Boolean(parsed && policy.getLocalOrigin() && parsed.origin === policy.getLocalOrigin())
        const win = BrowserWindow.fromWebContents(targetContents) ?? undefined
        void showLoadErrorInContents(targetContents, {
          mode: isLocal ? "local" : "cloud",
          targetUrl: validatedUrl || null,
          error: { code: errorDescription || `ERR_${errorCode}` },
          retry: async () => {
            if (isLocal) {
              await openLocal(win)
            } else if (parsed && policy.isTrustedAppOrigin(parsed.href)) {
              await openUrlInWindow(parsed, "cloud", () => openCloud(win), win)
            } else {
              await openCloud(win)
            }
          },
        })
      },
      handleBlockedNavigation: (targetContents, { mode, text }) => {
        if (targetContents.isDestroyed() || stateFor(targetContents).showingErrorPage) return
        const win = BrowserWindow.fromWebContents(targetContents) ?? undefined
        void showLoadErrorInContents(targetContents, {
          mode,
          error: null,
          text,
          retry: () => (mode === "local" ? openLocal(win) : openCloud(win)),
        })
      },
    }))
  })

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
    void openInitialTarget(mode)
  })

  await openInitialTarget()
}

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit()
})

void app.whenReady().then(startDesktopApp).catch(error => {
  const win = BrowserWindow.getAllWindows()[0] ?? createCharioxWindow()
  const formatted = formatLoadErrorMessage(error, "cloud")
  const retryHref = createLoadErrorRetryHref(randomBytes(16).toString("hex"))
  const dataUrl = buildLoadErrorDataUrl({
    title: "Cannot open Chariox",
    message: "Start Chariox on this machine with the local interface enabled, or check your Chariox Cloud address, then try again.",
    detail: formatted.detail,
    targetUrl: null,
    retryHref,
  })
  win.webContents.on("will-attach-webview", event => { event.preventDefault() })
  win.webContents.on("will-navigate", (event, nextUrl) => {
    event.preventDefault()
    if (nextUrl === retryHref) {
      void startDesktopApp().catch(() => {})
    }
  })
  void win.loadURL(dataUrl).finally(() => {
    if (!win.isDestroyed()) {
      win.show()
      win.focus()
    }
  })
})
