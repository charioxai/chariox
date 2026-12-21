// SPDX-License-Identifier: AGPL-3.0-only
export {
  CLIENT_VIEW_CHROMIUM_ARGS,
  CLIENT_VIEW_CHROMIUM_PREFERENCES,
  DESKTOP_SHELL_CHROMIUM_ARGS,
} from "./av1-chromium-policy.js"
export {
  buildChromiumLaunchArgs,
  defaultDesktopDataDir,
  findChromiumExecutable,
  launchRestrictedChromium,
  preparePersistentProfile,
  prepareRestrictedProfile,
  writeLaunchBootstrapFile,
  type ChromiumLaunchArgOptions,
  type LaunchChromiumOptions,
  type LaunchedChromium,
} from "./chromium-launcher.js"
export { startDesktopHost, type DesktopHostOptions, type RunningDesktopHost } from "./desktop-host.js"
export {
  controlPlaneLaunchUrl,
  createElectronSecurityPolicy,
  DEFAULT_CLOUD_CONTROL_PLANE_URL,
  parseElectronLaunchOptions,
  resolveElectronLaunchTarget,
  type ElectronLaunchMode,
  type ElectronLaunchOptions,
  type ElectronLaunchTarget,
  type ElectronNavigationDecision,
  type ElectronSecurityPolicy,
  type ElectronWebContentsGuard,
  type ElectronWindowOpenDecision,
} from "./electron-policy.js"
export {
  isIgnoredDevPath,
  MAX_DEV_PACK_BYTES,
  MAX_DEV_PACK_FILES,
  packDevFolder,
  watchDevFolder,
  type DevFolderWatcher,
  type DevPackBundle,
  type DevPackFile,
  type WatchDevFolderOptions,
} from "./dev-folder-watch.js"
export {
  APP_VIEW_HOST_PATH,
  buildAttestationScript,
  computeDocumentCsp,
  DESKTOP_LAUNCH_PATH,
  DESKTOP_SESSION_COOKIE,
  DESKTOP_TERMINAL_PATH,
  extractAppViewHostCsp,
  injectDesktopAttestation,
  startDesktopLoopbackServer,
  TRUSTED_APP_VIEW_HOST_PATH,
  VISUAL_HOST_PATH,
  type DesktopAttestation,
  type DesktopContainmentMode,
  type DesktopLocalKernelConfig,
  type DesktopLoopbackRequestRecord,
  type DesktopLoopbackServer,
  type DesktopLoopbackServerOptions,
} from "./loopback-server.js"
