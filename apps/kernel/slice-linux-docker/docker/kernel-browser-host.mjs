// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { PaymentActions } from "./kernel-browser-payment.mjs";
import { captureBackgroundRenderer } from './kernel-browser-background.mjs';
import { HostDownloads } from "./kernel-browser-downloads.mjs";
import { BrowserHeaderState, validFaviconPngBase64 } from "./kernel-browser-header.mjs";
import {
  TabHistoryRegistry,
  TabFormDraftRegistry,
  CAPTURE_FORM_DRAFTS_EXPRESSION,
  buildRestoreFormDraftsExpression,
  FORM_DRAFT_CHECKPOINT_MS,
  normalizeDraftUrl,
} from "./kernel-browser-history.mjs";
import {resolveDisplayTarget,nativeStateObservationOptions} from './kernel-browser-display-document.mjs';
import { restoreCardFrames } from './kernel-browser-card-frame.mjs';
import { rememberCardReferences, resolveCardRegion, forgetCardAnchor, POPUP_OPENER_LOST_REASON } from './kernel-browser-card-region.mjs';
import {capturePageScreenshot} from './kernel-browser-screenshot.mjs';
import {REGION_KEYS,regionScreenshot} from './kernel-browser-screenshot-region.mjs';
import {saveResource} from './kernel-browser-save.mjs';
import {waitForPage} from './kernel-browser-wait.mjs';
import { mirror2ObserverExpression } from './kernel-browser-mirror2-observer.mjs';
import {captureVisiblePage,pngFallbackCommand,subscribeVisiblePage,visiblePageInputSource,viewerPageInputActive,nativeInputDocumentTarget} from './kernel-browser-page-display.mjs';
import {reserveDisplay,maxDisplays} from './kernel-browser-display-admission.mjs';
import { DesktopDisplay } from './kernel-desktop-display.mjs';
import {displayGeometry as geometry,hostViewport,featureOn,chromeBandHeight,pageBound,pageLimit} from './kernel-browser-geometry.mjs';
import {DisplayCpuGovernor} from './kernel-browser-cpu-governor.mjs';
// MD-2: sessionless host adapter over the shared controller/CDP implementation.
import { arrivingLoaderId, classifyNavigationLoadError, navigationStillLoading, sendNavigation } from "./browser-controller-compatibility.mjs";
import { AgentToolRefusal, CaptureRefusal, PointerOutsideViewport, ResizeRefusal, UserDomainRefusal, isTransientTabGroupsError } from "./kernel-browser-refusal.mjs";
import { mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { hostname } from "node:os";
import { randomUUID } from "node:crypto";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import { displayTiming, slowMark, stallWatch, timestamp, timedHostRequests } from './kernel-browser-timing.mjs';
import { machineCannotStart, hostErrorLabel, hostFailureMessage, classifyBrowserExit, browserExitSummary, isCrashExit } from './kernel-browser-error-label.mjs';
import { isKeychainPromptWaiting, macosKeychainWaitingMessage } from './kernel-browser-macos.mjs';
// The kernel's daemon log carries the lines of the controller's stderr that start with this prefix (fixed labels only).
const LAUNCH_FAILURES_BEFORE_REBUILD = 3;
const lifecycleLog = text => process.stderr.write(`CHARIOX-LOG ${text}\n`);
function validSavedWindowLayout(layout) {
  return Number.isSafeInteger(layout?.width) && Number.isSafeInteger(layout?.height)
    && layout.width >= 320 && layout.height >= 200
    && layout.width <= pageLimit.side && layout.height <= pageLimit.side
    && layout.width * layout.height <= pageLimit.area
    && layout.width % 2 === 0 && layout.height % 2 === 0
    ? { width: layout.width, height: layout.height }
    : null;
}
import { BrowserCdpClient, isTrustedStaleReferenceError, publicBrowserCaptureFailure } from "./browser-controller-cdp.mjs";
import { BrowserControllerStdioServer } from "./browser-controller.mjs";
import { NativeAccessibility } from './native-accessibility.mjs';
import { NativeComputer } from './native-computer.mjs';
import { HostChromium } from "./kernel-browser-process.mjs";
import { BrowserRecovery } from "./kernel-browser-recovery.mjs";
import { requireBrowserMemory } from './browser-memory.mjs';
import { admitComputerMutation, blockedUrl, extensionManagementUrl, EXTENSIONS_REFUSED } from "./kernel-browser-policy.mjs";
import { ChromeTabGroups, writeTabGroupsExtension } from "./kernel-browser-tab-groups.mjs";
import { listSignedInSites, normalizeSignOutSite, signOutSite } from "./kernel-browser-sites.mjs";
import {nativeWindowInventory} from './kernel-browser-native-windows.mjs';
import { ChromeWindows, InputArbiter } from "./kernel-browser-chrome-window.mjs";
import { StateSignal, stateChangingEvent } from "./kernel-browser-state-signal.mjs";
import { redactObservation, redactSnapshot, redactBrowserState } from "./browser-controller-snapshot.mjs";
import {resizeBrowserPage} from './kernel-browser-resize.mjs';
import { HistoryNavigationRefused, TextInsertionRefused, dropAsyncWheels, inputHostTab } from "./kernel-browser-input.mjs";
import { publicUploadFailure } from "./kernel-browser-upload.mjs";
import { BusyInputQueue, lateInputAck, markDispatched } from "./kernel-browser-input-queue.mjs";
import { BrowserPopupEvidence, popupActionId } from "./kernel-browser-popup-evidence.mjs";
import { assertNotCancelled, BrowserActionError, raceNotCancelled } from "./browser-controller-actions.mjs";
import { captureProtectedDisplay } from "./kernel-browser-region-protection.mjs";

import { MirrorService, MirrorInputEpochRefusal } from "./kernel-browser-mirror.mjs";
import { VisitedLinks } from "./kernel-browser-visited-links.mjs";
import { WindowForeground } from './kernel-browser-foreground.mjs';
import { BrowserAudioHub } from './kernel-browser-audio.mjs';
import { AppSoundListener, AppSoundPlayer } from './kernel-browser-app-sound.mjs';
import { warmNativeCodecEnvironment } from './kernel-browser-native-codec.mjs';
import { nativeWorkerResource } from './kernel-browser-native-worker.mjs';
import { SampleLane } from './kernel-browser-sample-lane.mjs';
import { DisplaySessions } from './kernel-display-resumption.mjs';
import { DisplayDocuments } from './kernel-browser-display-document.mjs';
import { filmBelow, hideFilms } from './kernel-browser-film-below.mjs';

// Private display operations may overlap input; lifecycle still settles all
// owned work before closing. Public admission/Vault barriers stay in Rust.
// MP-08/MP-10: a refused native start mostly clears within a second (the
// window resize landing, a transient overlay); persistent refusals back off
// to one attempt a minute.
export const nativeRetryDelayMs = attempts => Math.min(60_000, 1_000 * 2 ** (attempts - 1));

export function scheduleHostRequest(request, browser, viewport = hostViewport(), nativeDesktop = false) {
  // MP-08/MP-10: App drains wait for enqueue, so the shared bridge lane must
  // stay independent of input and lifecycle barriers on the host as in Rooms.
  // A native desktop's default page crop never resizes Chrome; its protected
  // first sample may wait without parking input. Legacy full-page setup still
  // applies viewport geometry and must retain the barrier.
  // A state poll waits for every page's reconcile: once the viewport is applied
  // it only observes, so input does not queue behind it.
  // Ending a person's parked input never waits behind a browser operation: its authority is already gone.
  // Ending the viewers' waits makes room for an operation, so it never queues behind one either.
  return ['host.end_waits','host.browser.retire_input','host.browser.retire_observer','host.downloads.wait','host.sound'].includes(request.method) || request.method === 'host.browser' && request.params?.op === 'dialog' ||
    request.method === 'host.secret' && ['peek_password_save', 'discard_password_save'].includes(request.params?.op) ||
    ['host.browser','host.computer'].includes(request.method) && (request.params?.op === 'screenshot' &&
    typeof request.params.display_subscription_id === 'string' || request.params?.op === 'mirror_next' && typeof request.params.subscription_id === 'string' ||
    (request.params?.op === 'state' || request.params?.op === 'mirror_subscribe' && request.params.wire === 2 || request.params?.op === 'display_subscribe' && (request.params.target || nativeDesktop && request.method === 'host.browser')) && browser?.canReconcileConcurrently?.(viewport) === true ||
    // An agent's save waits on the page session's fetch: it resolves only its own Tab and checks its authority before writing.
    request.params?.op === 'state_signal' || request.params?.op === 'wait' || request.params?.op === 'save' || request.params?.op === 'state' && browser?.dialogDefaults?.pending().length > 0 ||
    ['chrome_window_follow', 'note_selection', 'pointer_cursor', 'popup_region', 'signed_in_sites', 'audio_subscribe', 'audio_set_speaker', 'audio_next', 'audio_unsubscribe'].includes(request.params?.op) ||
    // Releasing a display's compositor takes seconds; the person's input and resize must not queue behind it.
    request.method === 'host.browser' && request.params?.op === 'unsubscribe')
    ? {kind:'bridge'} : {kind:'barrier'};
}
const TAB_LIMIT = 128;
// Rows 1667 & 1768: how long a human address-bar navigation waits on Page.navigate before answering still_loading
// so clicks and typing on the current page (or other tabs) are never blocked behind a slow server.
const HUMAN_NAVIGATE_TIMEOUT_MS = 250;
// Row 1835: how long one question to a leaving page may stay open before non-Input.* actions (scroll_to, set, selection) park.
const LEAVING_PROBE_MS = 250;
// Rows 1667 & 1768: Chrome still executes Input.* live on the shown document while a slow next page waits for headers,
// when the mirror stream can resolve the target from cached geometry without Runtime.evaluate.
// A Tab the person types or clicks in is theirs until they have been idle this long (an agent's input to it waits).
export const PERSON_IDLE_MS = 2000;
// B3: a viewer's hover move or leave (no button) is the person's pointer, not the person acting in the Tab.
const hoverMove = command => command.op === 'input' && command.input?.kind === 'mirror' && ['move', 'leave'].includes(command.input.action?.kind);
// Passive DOM-mirror teardown/hover/selection signals must not hijack pendingActive after a foreground open or show_tab.
const passiveMirrorInput = command => command.op === 'input' && command.input?.kind === 'mirror' && ['move', 'leave', 'blur', 'selection'].includes(command.input.action?.kind);
const SHOW_TAB_WAIT_MS = 1000;
// The answer to a Show tab carries the state read if it finishes in time; a busy renderer of another Tab never holds it.
const SHOW_TAB_OBSERVE_MS = 500;
// How often the focus emulation of the Tabs agents work in behind the shown one is asserted again.
const BACKGROUND_KEEP_MS = 1500;
// An agent Tab renders at full speed behind the shown one only this long after the agent's last action in it; an idle
// one stops scheduling frames, and the agent's next action wakes it before acting.
export const BACKGROUND_IDLE_MS = 30_000;
// Let page timers and requests run between agent actions without extending the full-speed capture lease.
const AGENT_FREEZE_IDLE_MS = 120_000;
// The shown Tab renders into the owned window at full rate whether or not anyone watches it. With no viewer stream
// and no request for this long it is frozen (hidden: no frames, no page tasks) until the next request wakes it.
export const SHOWN_IDLE_MS = 120_000;
// Unwatched Tabs that are neither viewed by a person nor driven by an agent pause active <video> after this grace.
export const UNWATCHED_MEDIA_PAUSE_MS = 5_000;
// Row 1484: non-active, unwatched, unprotected background Tabs freeze after this idle grace on computers / default.
export const BACKGROUND_FREEZE_MS = 30_000;
// Row 2285: short limits apply only to tabs whose last viewer was the phone's own kiosk screen.
export const PHONE_SHOWN_IDLE_MS = 5_000;
export const PHONE_UNWATCHED_MEDIA_PAUSE_MS = 250;
export const PHONE_BACKGROUND_FREEZE_MS = 5_000;
// How long unseen tab audio (WebAudio / detached Audio / iframe) must stay silent in Chrome before dropping tab.audible.
export const SILENT_MEDIA_MS = 30_000;
const SHOWN_IDLE_CHECK_MS = 5_000;
const PAUSE_MEDIA_TIMEOUT_MS = 600;
// Row 2701: how long an agent's Open waits, after Chrome's answer, to hear that the page is shown.
const OPEN_COMMIT_WAIT_MS = 500;
// Unwatched Tabs pause playing silent/muted <video> elements (stopping background muted video decode)
// while leaving audible <video>, <audio>, Web Audio music, and live MediaStream calls running on Home or behind another tab (Row 1566 / 2285).
const pauseVideoExpression = (pauseAudible = false, tabAudible = false) => `(() => {
  const pauseAudible = ${pauseAudible ? 'true' : 'false'};
  const tabAudible = ${tabAudible ? 'true' : 'false'};
  let paused = 0;
  let pausedAudible = 0;
  let audioPlaying = 0;
  const key = Symbol.for('chariox.unwatchedPausedVideos');
  const remembered = Array.isArray(globalThis[key]) ? globalThis[key] : (globalThis[key] = []);
  let liveStreamPlaying = 0;
  const isLiveStream = (el) => {
    try {
      const src = el.srcObject;
      if (!src) return false;
      if (typeof MediaStream !== 'undefined' && src instanceof MediaStream) {
        return typeof src.getTracks === 'function' ? src.getTracks().some(t => t.readyState === 'live') : true;
      }
      return Boolean(typeof src.getTracks === 'function' && src.getTracks().some(t => t.readyState === 'live'));
    } catch { return false; }
  };
  const hasNoAudioTrack = (video) => {
    try {
      if (tabAudible || (video.webkitAudioDecodedByteCount ?? 1) > 0 || !video.played) return false;
      let played = 0;
      for (let i = 0; i < video.played.length; i++) played += video.played.end(i) - video.played.start(i);
      return played >= 1 && (video.webkitDecodedFrameCount ?? 0) > 5;
    } catch { return false; }
  };
  const visit = (doc) => {
    if (!doc) return;
    for (const video of doc.querySelectorAll('video')) {
      try {
        if (!video.paused && !video.ended) {
          if (isLiveStream(video)) {
            liveStreamPlaying++;
            continue;
          }
          const audible = !video.muted && (video.volume ?? 1) > 0 && !hasNoAudioTrack(video);
          if (audible && !pauseAudible) {
            audioPlaying++;
            continue;
          }
          video.pause();
          if (!remembered.includes(video)) remembered.push(video);
          paused++;
          if (audible) pausedAudible++;
        }
      } catch {}
    }
    for (const audio of doc.querySelectorAll('audio')) {
      try {
        if (!audio.paused && !audio.ended && ((!audio.muted && (audio.volume ?? 1) > 0) || isLiveStream(audio))) {
          if (isLiveStream(audio)) liveStreamPlaying++;
          else audioPlaying++;
        }
      } catch {}
    }
    for (const el of doc.querySelectorAll('*')) {
      try { if (el.shadowRoot) visit(el.shadowRoot); } catch {}
    }
    for (const frame of doc.querySelectorAll('iframe')) {
      try { visit(frame.contentDocument); } catch {}
    }
  };
  visit(document);
  return { paused, pausedAudible, audioPlaying, liveStreamPlaying, remembered: remembered.length };
})()`;
const PAUSE_VIDEO_EXPRESSION = pauseVideoExpression(false);
// Row 2532: when an agent opens or navigates a foreground page for the person (`_bring_to_front`),
// count that as the person's press for this one document only and take back autoplay mute.
const REQUESTED_PLAYBACK_GRANT_TTL_MS = 15_000;
const GRANT_REQUESTED_PLAYBACK_EXPRESSION = `(() => {
  let resumed = 0, unmuted = 0;
  const visit = (root) => {
    if (!root) return;
    for (const media of root.querySelectorAll ? root.querySelectorAll('video, audio') : []) {
      const intentionallyMuted = media.defaultMuted || media.hasAttribute('muted');
      if (media.muted && !intentionallyMuted && (!media.paused || media.autoplay)) {
        media.muted = false;
        unmuted++;
      }
      if (media.paused && !media.ended && media.autoplay && !intentionallyMuted) {
        const p = media.play();
        if (p && typeof p.catch === 'function') p.catch(() => {});
        resumed++;
      }
    }
    for (const el of root.querySelectorAll ? root.querySelectorAll('*') : []) {
      if (el.shadowRoot) visit(el.shadowRoot);
      if (el.tagName === 'IFRAME') {
        try { if (el.contentDocument) visit(el.contentDocument); } catch (_err) { /* cross-origin iframe */ }
      }
    }
  };
  visit(document);
  return { resumed, unmuted };
})()`;
// Row 2280: resume only the <video> elements this host paused while unwatched; always drain the list
// so a later return never restarts a video the person paused themselves.
const RESUME_VIDEO_EXPRESSION = `(() => {
  const key = Symbol.for('chariox.unwatchedPausedVideos');
  const remembered = globalThis[key];
  delete globalThis[key];
  if (!Array.isArray(remembered)) return 0;
  let resumed = 0;
  const kick = (video, attempt = 0) => {
    try {
      if (!video || !video.isConnected || !video.paused || video.ended) return;
      const p = video.play();
      if (p && typeof p.catch === 'function') {
        p.catch(() => {
          if (attempt < 4) setTimeout(() => kick(video, attempt + 1), 50);
        });
      }
    } catch {}
  };
  for (const video of remembered) {
    try {
      if (video && video.isConnected && video.paused && !video.ended) {
        kick(video);
        resumed++;
      }
    } catch {}
  }
  return resumed;
})()`;
// A group's mark: a dot at rest, a spinner while the agent acts, and "needs you" while a card asks the person to act in one of its Tabs.
const SPINNER = ['◐', '◓', '◑', '◒'], IDLE_MARK = '●', NEEDS_MARK = '▲';
// How long a spinner stays after an agent's last action in a Tab, so a short action is still seen.
const SPINNER_LINGER_MS = 1500;
// Host operations that never dispatch input into a page: cancelling one cannot leave a key or button held, so it
// never resets the browser. Row 745: reading or clearing a site's sign-in is browser storage, not page input.
const NON_INPUT_OPS = new Set(['signed_in_sites', 'sign_out_site', 'chrome_window_follow', 'state', 'snapshot', 'screenshot', 'save', 'wait', 'rest', 'unsubscribe', 'note_selection', 'mirror_subscribe', 'mirror_next', 'mirror_close', 'display_subscribe', 'display_attach', 'display_suspend', 'display_resume', 'display_input_target', 'pointer_cursor', 'popup_region', 'audio_subscribe', 'audio_set_speaker', 'audio_next', 'audio_unsubscribe']);
// MP-08/MP-10: opt-in timing names Tab lifecycle ops (fixed labels, never page values).
const SLOW_OP_MS = 1000;
const POST_INPUT_OBSERVE_MS = 500;
// A click or key arriving while the page is loading waits this long for its document to be identified, instead of being refused.
const INPUT_DOCUMENT_WAIT_MS = 1500;
// `promise`'s value, or null once `ms` have passed (the promise is left to settle on its own).
const withinMs = (promise, ms) => { let timer; return Promise.race([promise, new Promise(resolve => { timer = setTimeout(resolve, ms, null); })]).finally(() => clearTimeout(timer)); };
const TIMED_OPS = new Set(['start', 'state', 'open', 'close', 'navigate', 'mirror_subscribe', 'display_subscribe']);
const inputKinds = { click: 1, text: 2, key: 3, scroll: 4 };
const disablesWebBotAuth = value => value === null || (value && typeof value === "object" && value.disabled === true);
function restorationUrl(url) {
  try { return navigationUrl(url); } catch { return "about:blank"; }
}

export function navigationUrl(raw) {
  if (typeof raw !== "string" || raw.length > 8192) throw new Error("invalid browser URL");
  const url = new URL(raw);
  if (url.href !== "about:blank" && !["http:", "https:"].includes(url.protocol)) throw new Error("browser URL must be HTTP(S) or about:blank");
  if (url.username || url.password) throw new Error("browser URL credentials are forbidden");
  return url.href;
}

export class KernelBrowserHost {
  constructor(root, { appStorageRoot, keychainPromptWaiting = isKeychainPromptWaiting, keychainNavProbeDelayMs = 4_000, keychainCookieProbeTimeoutMs = 800, machineName = null, chromiumFactory = null, chromium = new HostChromium(root, { appStorageRoot, keychainPromptWaiting }), browserFactory = connection => new BrowserCdpClient({ connectionFactory: () => connection, permissionRequests: true, passwordCapture: true, focusWorldSource: mirror2ObserverExpression() }), personIdleMs = PERSON_IDLE_MS, backgroundIdleMs = BACKGROUND_IDLE_MS, shownIdleMs = SHOWN_IDLE_MS, unwatchedMediaPauseMs = UNWATCHED_MEDIA_PAUSE_MS, backgroundFreezeMs = BACKGROUND_FREEZE_MS, phoneShownIdleMs = Math.min(shownIdleMs, PHONE_SHOWN_IDLE_MS), phoneUnwatchedMediaPauseMs = Math.min(unwatchedMediaPauseMs, PHONE_UNWATCHED_MEDIA_PAUSE_MS), phoneBackgroundFreezeMs = Math.min(backgroundFreezeMs, PHONE_BACKGROUND_FREEZE_MS), silentMediaMs = SILENT_MEDIA_MS } = {}) {
    this.root = root;
    this.personIdleMs = personIdleMs; this.backgroundIdleMs = backgroundIdleMs;
    this.shownIdleMs = shownIdleMs; this.unwatchedMediaPauseMs = unwatchedMediaPauseMs;
    this.backgroundFreezeMs = backgroundFreezeMs;
    this.phoneShownIdleMs = phoneShownIdleMs; this.phoneUnwatchedMediaPauseMs = phoneUnwatchedMediaPauseMs;
    this.phoneBackgroundFreezeMs = phoneBackgroundFreezeMs;
    this.silentMediaMs = silentMediaMs;
    this.usedAt = Date.now(); this.running = 0; this.tabRunning = new Map(); this.frozen = null; this.freezing = null; this.freezingShown = null; this.freezingByTarget = new Map();
    this.turnTabs = new Map();
    this.unscopedAgentActivity = new Map();
    this.agentActivity = new Map(); this.tabUnwatchedAt = new Map(); this.tabLastViewerPhone = new Map();
    this.commitsToRead = new Set(); this.frozenTargets = new Map(); this.freezingTargets = new Set(); this.mediaPausedTargets = new Set(); this.pausedMedia = new Map(); this.mediaCheckedTargets = new Set(); this.audioPlayingTargets = new Set(); this.domAudioTargets = new Set(); this.silentSince = new Map();
    this.activeUploads = new Set();
    this.unwatchedTimer = null; this.unwatchedTimerAt = Infinity;
    this.shownTimer = setInterval(() => { this.freezing ??= this.freezeIdleShown().catch(() => {}).finally(() => { this.freezing = null; }); }, SHOWN_IDLE_CHECK_MS);
    this.shownTimer.unref?.();
    this.timing = displayTiming(root);
    this.visitedLinks = new VisitedLinks();
    this.stalls = stallWatch(this.timing);
    this.leavingProbes = new WeakMap();
    this.busyInputs = new BusyInputQueue(this.requestNow.bind(this), command => this.parkedState(command.observed_by ?? "adapter"), { lane: command => this.inputLane(command), away: command => Boolean(this.leavingFrame(command)), sameDocument: command => command.generation === this.generation && typeof command.document_id === 'string' && this.tabs.get(command.tab_id)?.document_id === command.document_id, event: (name, cause) => this.timing(cause ? hostErrorLabel(cause).replace('host_error', `busy_${name} by`) : `busy_${name}`, timestamp()) });
    this.retiredEpochs = new Map();
    this.chromium = chromium;
    // MP-08/MP-10/MP-11 (§2b): the native Chrome window binding and its input arbiter.
    this.chromeWindows = new ChromeWindows(this,{inventory:(display,pid,isCurrent)=>nativeWindowInventory({display,pid,isCurrent})});
    this.arbiter = new InputArbiter(this, this.chromeWindows);
    this.browserFactory = browserFactory;
    this.browser = null;
    this.stopped = false;
    this.lifecycle = Promise.resolve();
    this.restoredOpeners = new Map();
    this.launchFailures = 0;
    this.startRefusal = null;
    this.keychainPromptWaiting = keychainPromptWaiting;
    this.keychainNavProbeDelayMs = keychainNavProbeDelayMs;
    this.keychainCookieProbeTimeoutMs = keychainCookieProbeTimeoutMs;
    this.machineNameOverride = typeof machineName === "string" && machineName.trim() ? machineName.trim() : null;
    this.keychainWaitingError = null;
    this.keychainPausedConnection = null;
    this.keychainNavWaiting = null;
    this.keychainNavChecking = null;
    this.keychainNavTimers = new Map();
    this.keychainPendingUrls = new Map();
    // Row 548: only a host that built its own Chromium can build another.
    this.chromiumFactory = chromiumFactory ?? (arguments[1]?.chromium ? null : () => new HostChromium(root, { appStorageRoot, keychainPromptWaiting: this.keychainPromptWaiting }));
    this.recovery = new BrowserRecovery(this);
    this.savedGroups = [];
    this.generation = 0;
    this.observations = 0; this.observed = 0;
    this.tabs = new Map();
    this.paymentActions = new PaymentActions(root);
    this.webBotAuthRestoreUrls = new Map();
    this.webBotAuthProjects = new Map();
    this.popupEvidence = new BrowserPopupEvidence(TAB_LIMIT);
    this.displays = new Map();
    this.cpuGovernor = new DisplayCpuGovernor();
    this.watchedWindows = new Map();
    this.displayTeardowns = new Set();
    this.displayTeardownErrors = [];
    this.displaySessions = new DisplaySessions(this);
    this.scales = new Map();
    this.layouts = new Map();
    this.layoutRevisions = new Map();
    // The size the person's view gave the one Chrome window (protocol 629); null keeps the canonical page.
    this.windowLayout = null;
    // The windowLayout whose every step (all Tab layouts, stream geometry, window re-bind) completed.
    this.resizeSettled = null;
    this.inputEpochs = new Map();this.inputChangedAt=new Map();
    this.scrolling = new Map();
    this.sampleLanes = new Map();
    this.compositors = new Map();
    this.foreground = new WindowForeground();
    // The person's last deliberate input per Tab, and the background-run leases of Tabs agents work in.
    this.personInputAt = new Map(); this.backgroundHolds = new Map(); this.releasingBackground = new Map();
    this.agentBusy = new Map(); this.spin = 0; this.spinner = null; this.groupLabels = null; this.keepTimer = null;
    this.restoring = false;
    this.quarantinedRestoreUrls = new Map();
    this.deferredRestoreTabs = new Map();
    this.resumingRestoreTabs = new Map();
    this.savedFavicons = new Map();
    this.pendingRestoreUrls = new Map();
    this.pendingRestoreLayout = null;
    this.rapidCrashes = 0;
    this.lastStartedAtMs = null;
    this.lastCrashAtMs = null;
    this.pendingCrashExit = null;
    this.adoptedByInput = new WeakSet();
    this.keepaliveTarget = null;
    this.replacingKeepalive = null;
    this.keepaliveReplacements = 0;
    this.observedDocuments = new Map();
    this.cardReferences = new Map();
    this.cardAnchors = new Map();
    this.cardFrames = new Map(); this.cardFrameRevision = 0; this.savedCardFrameRevision = 0;
    this.requestedPlaybackTargets = new Map();
    this.displayDocuments = new DisplayDocuments((stage, started, ended) => this.timing?.(stage, started, ended));
    this.stateSignal = new StateSignal();
    this.downloadSignal = new StateSignal();
    this.downloads = new HostDownloads({
      ownerRoot: root, notify: () => this.stateSignal.notify(), completed: () => { this.downloadSignal.notify(); this.scheduleUnwatchedCheck(); },
    });
    this.tabHistory = new TabHistoryRegistry();
    this.formDrafts = new TabFormDraftRegistry();
    this.formDraftTimers = new Map();
    this.formDraftRestoreTimers = new Set();
    this.formDraftRestoreTasks = new Set();
    this.secretFilledDocs = new Map();
    this.formDraftCheckpointMs = FORM_DRAFT_CHECKPOINT_MS;
    this.header = new BrowserHeaderState(() => this.stateSignal.notify(), {
      tabHistory: this.tabHistory,
      isDeferred: tabId => this.webBotAuthRestoreUrls.has(tabId) || this.deferredRestoreTabs.has(tabId),
      isLazyDeferred: tabId => this.deferredRestoreTabs.has(tabId),
      deferredFavicon: tabId => this.deferredRestoreTabs.get(tabId)?.favicon_png_base64 ?? this.savedFavicons.get(tabId) ?? null,
      onHistoryChanged: () => { if (!this.restoring && !this.stopping && this.browser) void this.save().catch(() => {}); },
      onFaviconChanged: (tabId, icon) => {
        this.savedFavicons.set(tabId, icon);
        if (!this.restoring && !this.stopping && this.browser) void this.save().catch(() => {});
      },
    });
    this.mirror = new MirrorService(this);
    this.audio = new BrowserAudioHub({
      startCapture: (target, { speaker } = {}) => {
        if (typeof this.tabGroups?.startAudioCapture !== "function") {
          throw new BrowserActionError("browser_audio_unavailable", "browser audio capture requires the kernel tab extension");
        }
        return this.tabGroups.startAudioCapture(target, speaker);
      },
      stopCapture: target => this.tabGroups?.stopAudioCapture?.(target),
      setCaptureSpeaker: (target, speaker) => this.tabGroups?.setAudioSpeaker?.(target, speaker),
    });
    this.soundListener = new AppSoundListener({ audio: this.audio, target: () => this.keepaliveTarget, onLost: () => this.sound.unheard() });
    this.sound = new AppSoundPlayer({ ready: signal => this.start({ signal }), target: () => ({ connection: this.browser?.connection, targetId: this.keepaliveTarget }), listen: on => this.soundListener.set(on) });
    this.protection = { values: [], targets: [], unknown: false };
    // MP-08/MP-11: desktop consumers place CDP protection regions on X11 pixels.
    if (this.chromium.desktop) this.chromium.desktop.browser = () => this.browser;
    // The owner's H.264 setting (kernel config `browser.h264`): off, no stream asks for H.264, so OpenH264 is neither downloaded nor used.
    this.h264 = process.env.CHARIOX_BROWSER_H264 !== '0';
    this.desktopDisplay = new DesktopDisplay(this);
    this.onNativeInput = () => this.desktopDisplay.wake();
    this.nativeAccessibility = new NativeAccessibility({binding:()=>this.chromium.desktop?.binding()});
    this.nativeComputer = new NativeComputer({ placement: 'host',
      timing: this.timing,
      binding: () => this.chromium.desktop?.binding(),
      wakeCapture: event => this.onNativeInput?.(event),
    });
  }
  async protect(policy) {
    if (!Array.isArray(policy.values) || policy.values.length > 256 || policy.values.some(value => typeof value !== "string" || !value) || !Array.isArray(policy.targets)) throw new Error("MD-5: invalid protection policy");
    if (policy.display_masked !== undefined && typeof policy.display_masked !== 'boolean') throw new Error('MD-5: invalid display audience');
    // The kernel's JSON has its own key order: compare the fields, or the first request would retire every bound stream.
    const fields = ({ values, targets, unknown, display_masked }) => JSON.stringify([values, targets, unknown, display_masked]);
    if (fields(policy) === fields(this.protection)) return {};
    const before = this.protection, changed = (a, b) => Number(JSON.stringify(a) !== JSON.stringify(b));
    // Counts only: which part of the policy replaced every bound stream.
    this.timing?.event?.('protection_replaced', { values_before: before.values.length, values_after: policy.values.length, values_changed: changed(before.values, policy.values),
      targets_before: before.targets.length, targets_after: policy.targets.length, targets_changed: changed(before.targets, policy.targets), unknown_before: Number(before.unknown === true), unknown_after: Number(policy.unknown === true) });
    // R1-S3/S4: a region screencast fences before the new policy (a Vault fill registers its target here first) takes effect.
    for (const entry of this.regionScreencasts?.values() ?? []) entry.source.fence('policy', true);
    for (const source of this.directVideoRegions ?? []) source.fence('policy', true);
    this.protection = policy;
    this.stateSignal.notify();
    await this.desktopDisplay.retireSource();
    this.nativeAccessibility.clear();
    this.mirror.invalidate();
    await this.closeCompositors();
    for (const stream of this.displays.values()) stream.invalidate(true, 'protection');
    if (this.browser) this.browser.protectedValues = new Set(policy.values);
    if (this.formDrafts.redact(policy.values) && this.browser) void this.save().catch(() => {});
    return {};
  }
  // MP-08/MP-10: concurrent reconciles (e.g. a native click that navigates)
  // share one writer; parallel renames of one temporary file raced (ENOENT).
  save() {
    const run = (this.saving ?? Promise.resolve()).catch(() => {}).then(() => this.write());
    this.saving = run;
    return run;
  }
  async write() {
    const name = path.join(this.root, "tabs.json");
    const active = [...this.tabs.values()].find(tab => tab.target_id === this.activeTarget);
    const data = { generation: this.generation, active_tab_id: active?.tab_id ?? null, groups: this.savedGroups,
      tabs: [...this.tabs.values()].slice(0, TAB_LIMIT).map(({ tab_id, url, title, opener_target_id, muted }) => {
        const live = [...this.tabs.values()];
        const opener = live.find(other => other.target_id === opener_target_id)?.tab_id;
        const quarantinedUrl = this.quarantinedRestoreUrls.get(tab_id);
        const deferred = this.webBotAuthRestoreUrls.get(tab_id);
        const deferredBg = this.deferredRestoreTabs.get(tab_id);
        const pendingRestoreUrl = this.pendingRestoreUrls.get(tab_id);
        const projectId = this.webBotAuthProjects.get(tab_id) ?? deferred?.projectId;
        const restoreUrl = quarantinedUrl ?? deferred?.url ?? deferredBg?.url ?? pendingRestoreUrl ?? url;
        const safeUrl = redactObservation(restoreUrl, this.protection.values) === restoreUrl ? restorationUrl(restoreUrl) : "about:blank";
        const rawTitle = (typeof title === "string" && title && title !== "about:blank" && title !== restoreUrl) ? title : (deferredBg?.title ?? title);
        const safeTitle = safeUrl !== "about:blank" && typeof rawTitle === "string" && rawTitle && rawTitle !== "about:blank" && redactObservation(rawTitle, this.protection.values) === rawTitle
          ? rawTitle.slice(0, 256)
          : null;
        const safeFavicon = safeUrl !== "about:blank"
          ? (validFaviconPngBase64(this.header.read({ tab_id }).favicon_png_base64)
            ?? validFaviconPngBase64(deferredBg?.favicon_png_base64)
            ?? validFaviconPngBase64(this.savedFavicons.get(tab_id)))
          : null;
        const serializedHistory = this.tabHistory.serialize(tab_id, safeUrl, this.protection.values);
        const formDraft = this.formDrafts.serialize(tab_id, serializedHistory.url, this.protection.values);
        return {
          tab_id,
          url: serializedHistory.url,
          ...(safeTitle ? { title: safeTitle } : {}),
          ...(safeFavicon ? { favicon_png_base64: safeFavicon } : {}),
          ...(serializedHistory.back.length ? { history_back: serializedHistory.back } : {}),
          ...(serializedHistory.forward.length ? { history_forward: serializedHistory.forward } : {}),
          ...(formDraft ? { form_draft: formDraft } : {}),
          ...(opener && opener !== tab_id ? { opener_tab_id: opener } : {}),
          ...(muted ? { muted: true } : {}),
          ...(projectId ? { web_bot_auth: true, web_bot_auth_project_id: projectId } : {}),
        };
      }) };
    data.active_tab_id = this.pendingActive?.tab_id ?? active?.tab_id ?? null;
    data.card_frames = [...this.cardFrames];
    const persistedLayout = this.resizeSettled ?? this.pendingRestoreLayout;
    data.window_layout = persistedLayout ? { width: persistedLayout.width, height: persistedLayout.height } : null;
    if (this.lastCrashAtMs !== null && this.rapidCrashes > 0) {
      data.last_crash_at_ms = this.lastCrashAtMs;
      data.rapid_crashes = this.rapidCrashes;
    }
    const serialized = JSON.stringify(data);
    if (serialized === this.lastSaved) return;
    await writeFile(`${name}.new`, serialized, { mode: 0o600 });
    await rename(`${name}.new`, name);
    this.lastSaved = serialized;
  }
  isBrowserLive(browser = this.browser) {
    return !!browser && browser === this.browser
      && this.chromium?.child?.exitCode === null && this.chromium?.child?.signalCode === null
      && this.chromium?.connection?.isOpen?.() !== false && browser.connection?.isOpen?.() !== false;
  }
  browserExitInfo(browser = this.browser) {
    if (browser?.exitInfo) return browser.exitInfo;
    const connection = browser?.connection;
    if (connection?.exitInfo) return connection.exitInfo;
    if (browser && browser !== this.browser) {
      return connection?.closeReason ? classifyBrowserExit({ cdpCloseReason: connection.closeReason }) : null;
    }
    if (this.chromium?.lastExit) return this.chromium.lastExit;
    const child = this.chromium?.child;
    if (child && (child.exitCode !== null || child.signalCode !== null)) {
      return classifyBrowserExit({ code: child.exitCode, signal: child.signalCode, cdpCloseReason: connection?.closeReason ?? null });
    }
    if (connection?.closeReason) return classifyBrowserExit({ cdpCloseReason: connection.closeReason });
    return null;
  }
  browserLostMessage(base, exitInfo) {
    const summary = browserExitSummary(exitInfo);
    return summary ? `${base} (${summary})` : base;
  }
  machineName() {
    if (this.machineNameOverride) return this.machineNameOverride;
    const fromEnv = (process.env.CHARIOX_MACHINE_ALIAS || process.env.CHARIOX_DAEMON_ALIAS || "").trim();
    if (fromEnv) return fromEnv;
    try {
      const host = hostname().replace(/\.local$/i, "").trim();
      return host || null;
    } catch {
      return null;
    }
  }
  makeKeychainWaitingError(error = null) {
    const out = new Error(macosKeychainWaitingMessage(this.machineName()));
    out.code = "browser_macos_keychain_waiting";
    if (error?.stack) out.stack = error.stack;
    return out;
  }
  hasLiveKeychainConnection() {
    const childAlive = this.chromium?.child?.exitCode === null && this.chromium?.child?.signalCode === null;
    if (!childAlive) return false;
    return this.keychainPausedConnection?.isOpen?.() === true
      || this.chromium?.connection?.isOpen?.() === true;
  }
  // Row 2647: on macOS, SecurityAgent can remain running in ps after earlier prompts even when Chrome is not blocked.
  // Confirm the cookie store itself is blocked (Network.getCookies / Storage.getCookies times out while Chrome stays live)
  // so a merely slow website never triggers a false Keychain wait notice.
  async isKeychainCookieStoreBlocked(targetId = null, timeoutMs = this.keychainCookieProbeTimeoutMs, explicitConnection = null) {
    const browser = this.browser;
    const connection = explicitConnection ?? browser?.connection;
    const isLive = () => browser && connection === browser.connection
      ? this.isBrowserLive(browser)
      : this.chromium?.child?.exitCode === null && this.chromium?.child?.signalCode === null && connection?.isOpen?.() === true;
    if (!isLive()) return false;
    const sessionId = targetId ? browser?.sessionsByTarget?.get(targetId) : undefined;
    const method = sessionId ? "Network.getCookies" : "Storage.getCookies";
    try {
      const result = await withinMs(
        connection.send(method, {}, sessionId, { timeoutMs }).then(() => "answered", error => error),
        timeoutMs + 100,
      );
      if (result === "answered") return false;
      if (result === null) return isLive();
      return result?.code === "browser_cdp_timeout" && isLive();
    } catch {
      return false;
    }
  }
  keychainPromptOpts() {
    const startedAfterMs = this.chromium?.activeLaunch?.startedAtMs;
    const chromePid = this.chromium?.browserPid ?? this.chromium?.process?.pid ?? null;
    return {
      ...(Number.isFinite(startedAfterMs) ? { startedAfterMs } : {}),
      ...(Number.isInteger(chromePid) && chromePid > 0 ? { chromePid } : {}),
    };
  }
  async classifyKeychainWaiting(error, live, { targetId = null, requireCookieBlock = false, connection = null } = {}) {
    if (error?.code === "browser_macos_keychain_waiting") return this.makeKeychainWaitingError(error);
    if (error?.code === "browser_cdp_timeout" && live && await this.keychainPromptWaiting(this.keychainPromptOpts()).catch(() => false)) {
      if (!requireCookieBlock || await this.isKeychainCookieStoreBlocked(targetId, this.keychainCookieProbeTimeoutMs, connection)) {
        return this.makeKeychainWaitingError(error);
      }
    }
    return error;
  }
  clearKeychainNavTimers(targetId = null) {
    if (!this.keychainNavTimers) return;
    if (targetId) {
      const timer = this.keychainNavTimers.get(targetId);
      if (timer) clearTimeout(timer);
      this.keychainNavTimers.delete(targetId);
      return;
    }
    for (const timer of this.keychainNavTimers.values()) clearTimeout(timer);
    this.keychainNavTimers.clear();
  }
  clearKeychainNavWaiting(targetId = null) {
    this.clearKeychainNavTimers(targetId);
    if (this.keychainPendingUrls) {
      if (targetId) this.keychainPendingUrls.delete(targetId);
      else this.keychainPendingUrls.clear();
    }
    if (this.keychainNavWaiting && (!targetId || this.keychainNavWaiting.targetId === targetId)) {
      this.keychainNavWaiting = null;
    }
  }
  watchKeychainNavigation(tab, browser, requestedUrl) {
    if (!tab?.target_id || !browser || !requestedUrl || requestedUrl === "about:blank") return;
    const targetId = tab.target_id;
    const tabId = tab.tab_id;
    this.clearKeychainNavTimers(targetId);
    this.keychainPendingUrls?.set(targetId, requestedUrl);
    if (this.keychainNavWaiting?.targetId === targetId) this.keychainNavWaiting = null;
    const initialDocumentId = browser.documentIdsByTarget?.get(targetId) ?? tab.document_id ?? "";
    const timer = setTimeout(() => {
      if (this.keychainNavTimers.get(targetId) === timer) this.keychainNavTimers.delete(targetId);
      void (async () => {
        const liveTab = this.tabs.get(tabId);
        if (!liveTab || liveTab.target_id !== targetId || !this.isBrowserLive(browser)) return;
        const frame = browser.currentPageFrame?.(targetId)?.frame;
        const currentDoc = browser.documentIdsByTarget?.get(targetId) ?? liveTab.document_id ?? "";
        if (frame?.url && frame.url !== "about:blank" && (!initialDocumentId || currentDoc !== initialDocumentId)) return;
        if (!await this.keychainPromptWaiting(this.keychainPromptOpts()).catch(() => false)) return;
        if (!await this.isKeychainCookieStoreBlocked(targetId, this.keychainCookieProbeTimeoutMs)) return;
        const stillTab = this.tabs.get(tabId);
        if (!stillTab || stillTab.target_id !== targetId || !this.isBrowserLive(browser)) return;
        const afterFrame = browser.currentPageFrame?.(targetId)?.frame;
        const afterDoc = browser.documentIdsByTarget?.get(targetId) ?? stillTab.document_id ?? "";
        if (afterFrame?.url && afterFrame.url !== "about:blank" && (!initialDocumentId || afterDoc !== initialDocumentId)) return;
        this.keychainNavWaiting = {
          tabId,
          targetId,
          browser,
          requestedUrl,
          initialDocumentId,
          error: this.makeKeychainWaitingError(),
        };
        this.stateSignal.notify();
      })();
    }, this.keychainNavProbeDelayMs);
    timer.unref?.();
    this.keychainNavTimers.set(targetId, timer);
  }
  async checkKeychainNavWaiting() {
    if (!this.keychainNavWaiting) return;
    if (this.keychainNavChecking) {
      await this.keychainNavChecking;
      if (this.keychainNavWaiting) throw this.keychainNavWaiting.error;
      return;
    }
    const check = (async () => {
      const entry = this.keychainNavWaiting;
      if (!entry) return;
      const tab = this.tabs.get(entry.tabId);
      if (!tab || tab.target_id !== entry.targetId || !this.isBrowserLive(entry.browser)) {
        if (this.keychainNavWaiting === entry) this.keychainNavWaiting = null;
        return;
      }
      const frame = entry.browser.currentPageFrame?.(entry.targetId)?.frame;
      const currentDoc = entry.browser.documentIdsByTarget?.get(entry.targetId) ?? tab.document_id ?? "";
      if (frame?.url && frame.url !== "about:blank" && (!entry.initialDocumentId || currentDoc !== entry.initialDocumentId)) {
        if (this.keychainNavWaiting === entry) this.keychainNavWaiting = null;
        return;
      }
      const stillBlocked = await this.keychainPromptWaiting(this.keychainPromptOpts()).catch(() => false)
        && await this.isKeychainCookieStoreBlocked(entry.targetId, this.keychainCookieProbeTimeoutMs);
      if (stillBlocked) return;
      if (this.keychainNavWaiting !== entry) return;
      this.keychainNavWaiting = null;
      // Row 2647: if answering Cancel in macOS Keychain left the tab on about:blank (or its prior document),
      // re-issue Page.navigate once so the requested page opens by itself.
      const latestDoc = entry.browser.documentIdsByTarget?.get(entry.targetId) ?? this.tabs.get(entry.tabId)?.document_id ?? "";
      const latestUrl = entry.browser.currentPageFrame?.(entry.targetId)?.frame?.url ?? "";
      const stillBlank = !latestUrl || latestUrl === "about:blank" || (entry.initialDocumentId && latestDoc === entry.initialDocumentId);
      if (stillBlank && entry.requestedUrl && entry.requestedUrl !== "about:blank" && this.isBrowserLive(entry.browser)) {
        const conn = entry.browser.connection;
        const sessionId = conn?.isOpen?.()
          ? (entry.browser.sessionsByTarget?.get(entry.targetId) ?? await entry.browser.ensureTargetSession(conn, entry.targetId).catch(() => null))
          : null;
        if (conn?.isOpen?.() && sessionId && this.isBrowserLive(entry.browser)) {
          await withinMs(conn.send("Page.navigate", { url: entry.requestedUrl }, sessionId).catch(() => null), 1500);
        }
      }
      this.stateSignal.notify();
    })();
    this.keychainNavChecking = check;
    try {
      await check;
    } finally {
      if (this.keychainNavChecking === check) this.keychainNavChecking = null;
    }
    if (this.keychainNavWaiting) throw this.keychainNavWaiting.error;
  }
  async start({ signal, allowStart = true } = {}) {
    assertNotCancelled(signal);
    if (this.starting) return this.starting;
    if (this.isBrowserLive()) return;
    if (this.keychainWaitingError) {
      if (this.hasLiveKeychainConnection()) {
        if (!allowStart) throw this.keychainWaitingError;
      } else {
        this.keychainWaitingError = null;
        this.keychainPausedConnection = null;
      }
    }
    if (!allowStart && !this.recovery.enabled) throw new BrowserActionError("browser_unavailable", "MP-11: user browser is stopped or unavailable; explicitly start/open the browser");
    // Row 2089: a browser this machine cannot start was not lost; every screen hears what is missing.
    if (!allowStart && this.recovery.waiting()) throw this.startRefusal ?? new BrowserActionError("browser_unavailable", this.browserLostMessage("MP-08: the browser was lost and restarts after a short wait", this.browserExitInfo()));
    const recovering = this.recovery.enabled;
    this.recovery.enabled = true;
    this.recovery.disarm();
    // MP-08/MP-10: attribution/state reads can arrive during teardown. Keep
    // their empty live inventory from replacing the durable recovery snapshot.
    this.restoring = true;
    // Recovery belongs to the shared browser, not the viewer whose read first
    // notices the loss. Its caller still checks cancellation after this wait.
    this.starting = this.serial(() => this.startNow({ signal: recovering ? undefined : signal }));
    try {
      const started = await this.starting;
      this.launchFailures = 0;
      this.startRefusal = null;
      this.keychainWaitingError = null;
      this.keychainPausedConnection = null;
      return started;
    }
    catch (error) {
      const stillOpen = error?.code === "browser_macos_keychain_waiting" && this.hasLiveKeychainConnection();
      if (stillOpen) {
        const waiting = this.makeKeychainWaitingError(error);
        this.keychainWaitingError = waiting;
        this.startRefusal = null;
        throw waiting;
      }
      this.keychainWaitingError = null;
      this.keychainPausedConnection = null;
      this.startRefusal = machineCannotStart(error) ? error : null;
      this.recovery.schedule();
      if (++this.launchFailures >= LAUNCH_FAILURES_BEFORE_REBUILD) { this.launchFailures = 0; this.rebuildChromium(); }
      throw error;
    }
    finally { this.starting = null; this.restoring = false; }
  }
  noteBrowserStable() {
    this.rapidCrashes = 0;
    this.lastStartedAtMs = null;
    this.lastCrashAtMs = null;
    this.pendingCrashExit = null;
    if (this.tabs.size) void this.save().catch(() => {});
  }
  async startNow({ signal } = {}) {
    this.stopped = false;
    // MP-08/MP-10: settle the last durable tab snapshot before replacing CDP.
    await this.saving?.catch(() => {});
    if (this.browser) {
      const prevExit = await this.chromium?.awaitExitInfo?.(250, this.browser.connection) ?? this.browserExitInfo(this.browser);
      if (prevExit && !this.browser.exitInfo) this.browser.exitInfo = prevExit;
      if (isCrashExit(prevExit)) this.pendingCrashExit = prevExit;
      else { this.pendingCrashExit = null; this.rapidCrashes = 0; this.lastCrashAtMs = null; }
    } else if (!this.pendingCrashExit && isCrashExit(this.chromium?.lastExit)) {
      this.pendingCrashExit = this.chromium.lastExit;
    }
    await this.desktopDisplay.close();
    this.stopping = true;
    try {
      await Promise.all([...this.displays.values()].map(stream=>this.removeDisplay(stream)));
      await Promise.all(this.displayTeardowns);
      await this.closeCompositors();
      await this.closeRegionScreencasts();
      await this.closeSpareRegionEncoder();
    } finally {
      this.stopping = false;
    }
    this.foreground.reset();
    this.sampleLanes.clear();this.inputChangedAt.clear();this.scrolling.clear();
    dropAsyncWheels(this.browser);

    clearInterval(this.keepTimer); this.keepTimer = null; this.frozen = null;
    await Promise.all([...this.backgroundHolds.keys()].map(target => this.releaseBackground(target)));
    // MP-11: retire helpers on the old display before Chromium recovery can
    // replace it. A failed key release still requires owned desktop teardown.
    this.clearKeychainNavWaiting();
    const pausedConnection = this.keychainPausedConnection && this.hasLiveKeychainConnection() ? this.keychainPausedConnection : null;
    this.keychainPausedConnection = null;
    const keepKeychainChromium = Boolean(
      pausedConnection
      || (this.keychainWaitingError && this.chromium?.child?.exitCode === null && this.chromium?.child?.signalCode === null && this.chromium?.connection?.isOpen?.() !== false),
    );
    let preserveDesktop = this.chromium.desktop?.isLive?.() === true;
    try { await this.nativeComputer.close(); }
    catch { preserveDesktop = false; } // a failed physical release still resets the owned display
    finally {
      if (!keepKeychainChromium) await this.chromium.stop(undefined, { preserveDesktop });
      this.nativeAccessibility.clear();
    }
    this.mirror.clear();
    await this.audio.retireAll("browser_stopped"); this.sound.lost();
    this.displays.clear(); this.scales.clear(); this.inputEpochs.clear();
    this.tabGroups?.close?.();this.tabGroups=null;
    await this.browser?.close();
    await this.downloads.close();
    this.browser = null;
    this.keepaliveTarget = null;
    this.replacingKeepalive = null;
    this.keepaliveReplacements = 0;
    if(this.displayTeardownErrors.length)throw new AggregateError(this.displayTeardownErrors.splice(0),'MD-DISPLAY: owned display teardown failed');
    this.backgroundHolds.clear();this.releasingBackground.clear();this.personInputAt.clear();
    clearInterval(this.spinner);this.spinner=null;this.agentBusy.clear();clearInterval(this.keepTimer);this.keepTimer=null;this.frozen=null;
    clearTimeout(this.unwatchedTimer);this.unwatchedTimer=null;this.unwatchedTimerAt=Infinity;
    this.turnTabs.clear();
    this.unscopedAgentActivity.clear();
    this.agentActivity.clear();this.tabUnwatchedAt.clear();this.frozenTargets.clear();this.freezingTargets.clear();this.mediaPausedTargets.clear();this.pausedMedia.clear();this.mediaCheckedTargets.clear();this.audioPlayingTargets.clear();this.domAudioTargets.clear();this.silentSince.clear();this.activeUploads.clear();
    this.clearFormDraftTimers();
    this.tabs.clear();this.restoredOpeners.clear();this.tabHistory.clear();this.formDrafts.clear();this.secretFilledDocs.clear();this.header.clear();this.layouts.clear();this.layoutRevisions.clear();this.windowLayout=null;this.resizeSettled=null;
    this.quarantinedRestoreUrls.clear();
    this.deferredRestoreTabs.clear();
    this.resumingRestoreTabs.clear();
    this.savedFavicons.clear();
    this.pendingRestoreUrls.clear();
    this.pendingRestoreLayout = null;
    this.popupEvidence.clear();
    this.observed = ++this.observations;
    this.observedDocuments.clear();
    this.cardReferences.clear();
    for (const id of this.cardAnchors.keys()) forgetCardAnchor(this, id);
    this.displayDocuments.clear();
    await mkdir(this.root, { recursive: true, mode: 0o700 });
    let saved = { generation: 0, tabs: [] };
    try { saved = JSON.parse(await readFile(path.join(this.root, "tabs.json"), "utf8")); }
    catch (error) { if (error.code !== "ENOENT") throw new Error("MD-2: browser tab registry is unreadable; preserve it for recovery"); }
    if (!Number.isSafeInteger(saved.generation) || saved.generation < 0 || !Array.isArray(saved.tabs)) {
      throw new Error("MD-2: invalid browser tab registry");
    }
    this.cardFrames = restoreCardFrames(saved.card_frames);
    this.cardFrameRevision = this.savedCardFrameRevision = 0;
    this.savedGroups = Array.isArray(saved.groups) ? saved.groups.slice(0, TAB_LIMIT).filter(group =>
      typeof group?.tab_id === 'string' && typeof group.label === 'string' && group.label.length <= 64) : [];
    const savedWindowLayout = validSavedWindowLayout(saved.window_layout);
    this.pendingRestoreLayout = savedWindowLayout;
    assertNotCancelled(signal);
    // MP-08/MP-10: relaunch at the device scale of the last display viewer.
    const connection = pausedConnection ?? await this.chromium.start({ preserveDesktop, windowLayout: savedWindowLayout });
    try{await this.nativeComputer.primeKeyboard();}catch(error){await this.chromium.stop(connection,{preserveDesktop});throw error;}
    assertNotCancelled(signal);
    this.browser = this.browserFactory(connection);
    if (this.browser?.rendererRecovery) {
      this.browser.rendererRecovery.shouldAutoReload = targetId => this.shouldAutoReloadCrashedTarget(targetId);
    }
    this.browser.pageTiming = this.timing;
    this.browser.onPermissionChanged = () => this.stateSignal.notify();
    this.browser.onPasswordSaveChanged = () => this.stateSignal.notify();
    this.browser.onFrameStoppedLoading = () => this.busyInputs.wake();
    this.requestedPlaybackTargets.clear();
    this.commitsToRead.clear();
    this.browser.onDocumentCommitted = (targetId, documentId, sessionId, url) => {
      this.noteCommittedDocument(targetId, documentId, url);
      this.handleRequestedPlaybackCommit(targetId, documentId, sessionId, url);
    };
    this.browser.onDocumentLoaded = (targetId, documentId, sessionId) => this.handleRequestedPlaybackLoad(targetId, documentId, sessionId);
    this.browser.visitedLinks = this.visitedLinks;
    connection.presentationFence?.bindOwner?.(this.browser, this.timing);
    this.browser.protectedValues = new Set(this.protection.values);
    this.pendingActive = typeof saved.active_tab_id === 'string'
      ? { tab_id: saved.active_tab_id, until: Date.now() + 30_000 }
      : null;
    this.generation = saved.generation + 1;
    this.watchedWindows.clear();
    this.chromeWindows.retire('browser_generation');
    // Publish the new generation before any restoration, so old references never revive.
    let deferredTabGroups = null;
    try {
      const connection = await this.browser.ensureConnection();
      await this.lockdown(connection);
      await this.downloads.start(connection, this.browser);
      // MP-08/MP-11: agent Tabs are grouped under the agent's name in the native strip.
      // Headed Linux displays, mirrors and resizes also depend on its native viewport/window reads.
      this.tabGroups = new ChromeTabGroups(connection, () => this.stateSignal.notify(), event => this.audio.onCaptureEvent(event));
      this.browser.nativeViewport = target => this.tabGroups?.viewport(target) ?? null;
      // The Tab the native window shows now (fresh read): a hidden Tab's screenshot needs no presentation restore.
      this.browser.nativeActiveTarget = () => this.tabGroups?.active?.() ?? null;
      let tabGroupsDir = null;
      try {
        tabGroupsDir = await writeTabGroupsExtension(this.chromium.filesRoot ?? this.root);
        await this.tabGroups.load(tabGroupsDir);
      } catch (error) {
        if (error?.code === 'browser_cdp_timeout' && tabGroupsDir && connection.isOpen?.() !== false) {
          // Row 2016: on a very slow disk Extensions.loadUnpacked can time out during cold startup.
          // Defer instead of discarding tabGroups permanently so startup finishes inside the host budget
          // and the first live viewer read (or background warm-up) attaches/reloads the extension.
          this.tabGroups.directory = tabGroupsDir;
          deferredTabGroups = this.tabGroups;
          this.tabGroups = null;
          lifecycleLog(`tab_groups_load_deferred ${hostErrorLabel(error).replace(/^host_error /, '')}`);
          this.timing('tab_groups_load_deferred', timestamp());
        } else {
          this.tabGroups?.close?.();
          this.tabGroups = null;
          lifecycleLog(`tab_groups_unavailable ${hostErrorLabel(error).replace(/^host_error /, '')}`);
          this.timing('tab_groups_unavailable', timestamp());
        }
      }
      const { targetInfos = [] } = await connection.send("Target.getTargets");
      // Headed Chromium exits when its last page closes. Keep one internal blank
      // target so startup and closing the last user tab never stop the browser.
      const pages = targetInfos.filter(target => target.type === "page");
      this.keepaliveTarget = await this.openKeepalive(connection, pages);
      if (this.tabGroups) {
        try {
          await this.tabGroups.keepalive(this.keepaliveTarget);
        } catch (error) {
          if ((error?.code === 'browser_cdp_timeout' || error?.message === 'MP-11: kernel tab-groups extension unavailable') && this.tabGroups.directory && connection.isOpen?.() !== false) {
            deferredTabGroups = this.tabGroups;
            this.tabGroups = null;
            this.timing('tab_groups_load_deferred', timestamp());
          } else {
            throw error;
          }
        }
      }
      for (const target of (await connection.send("Target.getTargets")).targetInfos.filter(target => target.type === "page")) {
        if (target.targetId !== this.keepaliveTarget) {
          await connection.send("Target.closeTarget", { targetId: target.targetId });
        }
      }
      await this.settleKeepaliveWindow(connection, this.keepaliveTarget);
      const restoreTabs = saved.tabs.slice(0, TAB_LIMIT);
      const now = Date.now();
      const crashExit = this.pendingCrashExit;
      this.pendingCrashExit = null;
      const inMemoryRapid = this.lastStartedAtMs !== null && now - this.lastStartedAtMs < 60_000 ? this.rapidCrashes : 0;
      const persistedRapid = typeof saved.last_crash_at_ms === "number" && now - saved.last_crash_at_ms < 60_000
        && Number.isSafeInteger(saved.rapid_crashes) && saved.rapid_crashes > 0
        ? saved.rapid_crashes : 0;
      const isCrash = isCrashExit(crashExit);
      const carryPersisted = !isCrash && crashExit === null && this.lastStartedAtMs === null && persistedRapid > 0;
      const rapidCrashes = isCrash ? Math.max(inMemoryRapid, persistedRapid) + 1 : (carryPersisted ? persistedRapid : 0);
      this.rapidCrashes = rapidCrashes;
      this.lastCrashAtMs = isCrash ? now : (carryPersisted ? saved.last_crash_at_ms : null);
      this.lastStartedAtMs = now;
      const quarantineIds = new Set();
      if (isCrash && rapidCrashes >= 3) {
        for (const tab of restoreTabs) {
          if (typeof tab.tab_id === "string" && restorationUrl(tab.url) !== "about:blank") quarantineIds.add(tab.tab_id);
        }
      } else if (isCrash && rapidCrashes >= 2) {
        const candidate = restoreTabs.find(tab => tab.tab_id === saved.active_tab_id && restorationUrl(tab.url) !== "about:blank")
          ?? [...restoreTabs].reverse().find(tab => restorationUrl(tab.url) !== "about:blank");
        if (candidate && typeof candidate.tab_id === "string") quarantineIds.add(candidate.tab_id);
      }
      if (quarantineIds.size > 0) {
        lifecycleLog(`browser_restore_quarantined scope=${rapidCrashes >= 3 ? "all" : "active"} count=${quarantineIds.size} rapid_crashes=${rapidCrashes}`);
      }
      // Row 2372: at cold start only the front restored tab loads immediately; background restored tabs
      // stay inert at about:blank with their saved title/icon/history until a person or agent opens or acts on them.
      const activeRestoreId = (typeof saved.active_tab_id === "string" && restoreTabs.some(t => t.tab_id === saved.active_tab_id))
        ? saved.active_tab_id
        : restoreTabs.at(-1)?.tab_id ?? null;
      const pendingRestoreNavigations = [];
      for (const tab of restoreTabs) {
        if (typeof tab.tab_id !== "string" || !tab.tab_id.startsWith("host-tab-")) throw new Error("MD-2: invalid saved tab identity");
        assertNotCancelled(signal);
        const url = restorationUrl(tab.url);
        const quarantined = quarantineIds.has(tab.tab_id);
        const hasWebBotAuth = tab.web_bot_auth === true && typeof tab.web_bot_auth_project_id === "string" && url !== "about:blank";
        const defer = !quarantined && hasWebBotAuth;
        const deferBg = !quarantined && !defer && url !== "about:blank" && tab.tab_id !== activeRestoreId;
        const savedTitle = typeof tab.title === "string" && tab.title ? tab.title.slice(0, 256) : "";
        const savedFavicon = url !== "about:blank" ? validFaviconPngBase64(tab.favicon_png_base64) : null;
        if (savedFavicon) this.savedFavicons.set(tab.tab_id, savedFavicon);
        const deferForLayout = Boolean(savedWindowLayout) && !quarantined && !defer && !deferBg && url !== "about:blank";
        if (quarantined) this.quarantinedRestoreUrls.set(tab.tab_id, url);
        if (hasWebBotAuth) this.webBotAuthProjects.set(tab.tab_id, tab.web_bot_auth_project_id);
        if (deferForLayout) {
          this.pendingRestoreUrls.set(tab.tab_id, url);
          pendingRestoreNavigations.push({ tabId: tab.tab_id, url });
        }
        if (typeof tab.opener_tab_id === "string" && tab.opener_tab_id.startsWith("host-tab-") && tab.opener_tab_id !== tab.tab_id) {
          this.restoredOpeners.set(tab.tab_id, { openerTabId: tab.opener_tab_id, generation: this.generation });
        }
        this.tabHistory.restoreTab(tab.tab_id, tab);
        this.formDrafts.restoreTab(tab.tab_id, tab, this.protection.values);
        await this.createTab(quarantined || defer || deferBg || deferForLayout ? "about:blank" : url, tab.tab_id, {
          signal,
          background: true,
          ...(quarantined ? { quarantinedRestoreUrl: url } : {}),
          ...(tab.muted === true ? { muted: true } : {}),
          ...(defer ? { deferredWebBotAuthRestoreUrl: url, webBotAuthProjectId: tab.web_bot_auth_project_id } : {}),
          ...(deferBg ? { deferredRestoreUrl: url, deferredRestoreTitle: savedTitle, deferredRestoreFavicon: savedFavicon } : {}),
          ...(deferForLayout ? { pendingRestoreUrl: url } : {}),
        });
      }
      // MP-08/MP-10: restore the registry in one inventory pass. A loading
      // background page must not delay every subsequent Tab's creation.
      // Every target now exists. Apply the pending Tab/App selection inside
      // this same inventory pass, after the restoration fence is released.
      this.restoring = false;
      await this.reconcile({ readOnly: true, focusWindow: true });
      await this.syncTabGroups(this.savedGroups,{restore:true});
      await this.rebindWindows();
      await this.restoreWindowLayout(savedWindowLayout, signal);
      this.pendingRestoreLayout = null;
      if (pendingRestoreNavigations.length > 0) {
        const activeTargetId = this.activeTarget;
        const ordered = [...pendingRestoreNavigations].sort((a, b) =>
          (this.tabs.get(a.tabId)?.target_id === activeTargetId ? 0 : 1)
          - (this.tabs.get(b.tabId)?.target_id === activeTargetId ? 0 : 1));
        for (const entry of ordered) {
          assertNotCancelled(signal);
          const restoredTab = this.tabs.get(entry.tabId);
          if (!restoredTab) continue;
          const sessionId = await this.browser.ensureTargetSession(connection, restoredTab.target_id);
          connection.send("Page.navigate", { url: entry.url }, sessionId).catch(() => {});
        }
      }
      await this.save();
      for (const tab of restoreTabs) {
        if (quarantineIds.has(tab.tab_id) || this.webBotAuthRestoreUrls.has(tab.tab_id) || this.isDeferredUnloaded(tab.tab_id)) continue;
        if (this.formDrafts.pendingFor(tab.tab_id)) this.scheduleFormDraftRestore(tab.tab_id, this.generation);
      }
      this.recovery.watch(connection);
      if (deferredTabGroups) {
        deferredTabGroups.keepaliveTarget = this.keepaliveTarget;
        this.tabGroups = deferredTabGroups;
        const pendingGroups = deferredTabGroups;
        deferredTabGroups = null;
        void pendingGroups.ensureSession().then(() => {
          if (this.tabGroups !== pendingGroups) return;
          if (this.savedGroups?.length) void this.applyTabGroups().catch(() => {});
          void this.rebindWindows().catch(() => {});
        }, () => {});
      }
      this.stateSignal.notify();
    } catch (error) {
      deferredTabGroups?.close?.();
      const liveConn = this.browser?.connection ?? (connection && typeof connection === "object" ? connection : null);
      const browserLive = this.chromium?.child?.exitCode === null && this.chromium?.child?.signalCode === null && liveConn?.isOpen?.() === true;
      const classified = await this.classifyKeychainWaiting(error, browserLive, {
        requireCookieBlock: browserLive,
        connection: liveConn,
      });
      if (classified?.code === "browser_macos_keychain_waiting" && browserLive) {
        this.lockdownOff?.(); this.lockdownOff = null;
        this.tabGroups?.close?.(); this.tabGroups = null;
        await this.downloads.close().catch(() => {});
        await this.browser?.close?.({ closeConnection: false }).catch(() => {});
        this.browser = null;
        this.keepaliveTarget = null;
        this.tabs.clear();
        this.keychainPausedConnection = liveConn;
        throw classified;
      }
      this.keychainPausedConnection = null;
      await this.stopNow({ recovering: true, preserveDesktop });
      throw classified;
    }
  }
  nativeWindowInventoryAvailable() {
    return Boolean(process.env.CHARIOX_BROWSER_DISPLAY_NATIVE_WORKER);
  }
  // MP-08/MP-10/MP-11: native binding changes stay on the host mutation lane.
  async rebindWindows({ rethrow = false } = {}) {
    if (!this.chromium.display || (this.nativeWindowInventoryAvailable && !this.nativeWindowInventoryAvailable())) return;
    try { await this.chromeWindows.resolve(); }
    catch (error) {
      this.chromeWindows.retire('window_changed');
      if (rethrow) throw error;
    }
  }
  isForegroundTarget(tab) {
    if (!tab) return false;
    if (this.pendingActive?.tab_id) return this.pendingActive.tab_id === tab.tab_id;
    return this.activeTarget === tab.target_id;
  }
  hasUnparkedDisplay(tabId) {
    const now = Date.now();
    for (const stream of this.displays.values()) {
      if (stream.tab_id === tabId && !stream.parked && stream.expires > now) return true;
    }
    return false;
  }
  async freeMainWatchedSlot(forTabId) {
    const mainHolder = [...this.watchedWindows.entries()].find(([id, entry]) => id !== forTabId && entry.slotIndex === 0);
    if (!mainHolder) return;
    const [otherTabId, otherEntry] = mainHolder;
    const otherTab = this.tabs instanceof Map ? this.tabs.get(otherTabId) : null;
    if (!otherTab || !this.hasUnparkedDisplay(otherTabId)) {
      this.watchedWindows.delete(otherTabId);
      return;
    }
    const usedSlots = new Set([...this.watchedWindows.values()].map(entry => entry.slotIndex));
    let freeSlot = 1;
    while (usedSlots.has(freeSlot)) freeSlot++;
    const otherSize = this.pageSize?.(otherTabId) ?? geometry;
    try {
      const moved = await this.tabGroups.assignWatchedWindow(
        otherTab.target_id,
        freeSlot,
        otherSize.width,
        otherSize.height + chromeBandHeight,
        pageBound.headed.side,
        pageBound.headed.side + chromeBandHeight,
      );
      if (moved && !moved.main && this.watchedWindows.get(otherTabId) === otherEntry) {
        otherEntry.slotIndex = freeSlot;
        otherEntry.windowId = moved.window_id;
      } else {
        if (moved && !moved.main && typeof this.tabGroups?.releaseWatchedWindow === 'function') {
          await this.tabGroups.releaseWatchedWindow(otherTab.target_id).catch(() => {});
        }
        if (this.watchedWindows.get(otherTabId) === otherEntry) this.watchedWindows.delete(otherTabId);
      }
    } catch {
      if (this.watchedWindows.get(otherTabId) === otherEntry) this.watchedWindows.delete(otherTabId);
    }
  }
  // Row 871: every watched Browser view gets its own normal Chrome window (same profile) so its front Tab paints
  // and streams natively at full rate. Only human display subscriptions call this; agents never open or front windows.
  // Row 1374: the active foreground Tab keeps Chrome's main window (slot 0) so tabGroups.active() / reconcile()
  // never sees an evicted foreground Tab as inactive and snaps active_tab_id back to a retained background Tab.
  async ensureWatchedWindow(tab, holderId) {
    if (!tab?.target_id || !this.chromium?.display || typeof this.tabGroups?.assignWatchedWindow !== 'function') return null;
    const isForeground = this.isForegroundTarget(tab);
    const existing = this.watchedWindows.get(tab.tab_id);
    if (existing && (!isForeground || existing.slotIndex === 0)) {
      existing.holders.add(holderId);
      return existing;
    }
    const tabGone = () => this.tabs instanceof Map && this.tabs.get(tab.tab_id)?.target_id !== tab.target_id;
    let slotIndex;
    if (isForeground) {
      await this.freeMainWatchedSlot(tab.tab_id);
      if (tabGone()) throw new UserDomainRefusal('stale_reference', 'region_retired');
      slotIndex = 0;
    } else {
      const usedSlots = new Set([...this.watchedWindows.values()].map(entry => entry.slotIndex));
      const activeHeldElsewhere = this.tabs instanceof Map && [...this.tabs.values()].some(other => other.tab_id !== tab.tab_id && this.isForegroundTarget(other));
      slotIndex = activeHeldElsewhere ? 1 : 0;
      while (usedSlots.has(slotIndex)) slotIndex++;
    }
    const size = this.pageSize?.(tab.tab_id) ?? geometry;
    let assigned;
    try {
      assigned = await this.tabGroups.assignWatchedWindow(
        tab.target_id,
        slotIndex,
        size.width,
        size.height + chromeBandHeight,
        pageBound.headed.side,
        pageBound.headed.side + chromeBandHeight,
      );
    } catch (error) {
      if (isTransientTabGroupsError(error, { stale: tabGone(), connection: this.browser?.connection })) {
        throw new UserDomainRefusal('stale_reference', 'region_retired');
      }
      throw error;
    }
    if (!assigned) return null;
    if (tabGone()) {
      if (!assigned.main && typeof this.tabGroups?.releaseWatchedWindow === 'function') {
        await this.tabGroups.releaseWatchedWindow(tab.target_id).catch(() => {});
      }
      throw new UserDomainRefusal('stale_reference', 'region_retired');
    }
    if (existing && this.watchedWindows.get(tab.tab_id) === existing) {
      const previousWindowId = existing.windowId;
      const wasSecondary = existing.slotIndex > 0;
      existing.slotIndex = assigned.main ? 0 : slotIndex;
      existing.windowId = assigned.window_id;
      existing.holders.add(holderId);
      if (wasSecondary && assigned.main) this.chromeWindows?.retireWindow?.(previousWindowId, 'view_promoted');
      return existing;
    }
    const entry = { slotIndex: assigned.main ? 0 : slotIndex, windowId: assigned.window_id, holders: new Set([holderId]) };
    this.watchedWindows.set(tab.tab_id, entry);
    return entry;
  }
  async releaseWatchedWindow(tabId, holderId = null) {
    const entry = this.watchedWindows.get(tabId);
    if (!entry) return;
    if (holderId !== null) {
      entry.holders.delete(holderId);
      if (entry.holders.size > 0) return;
    }
    this.watchedWindows.delete(tabId);
    if (entry.slotIndex > 0) {
      const tab = this.tabs.get(tabId);
      if (tab?.target_id && typeof this.tabGroups?.releaseWatchedWindow === 'function') {
        await this.tabGroups.releaseWatchedWindow(tab.target_id).catch(() => {});
      }
      this.chromeWindows.retireWindow?.(entry.windowId, 'view_unwatched');
    }
  }
  async syncTabGroups(groups,{restore=false}={}) {
    this.savedGroups = groups.slice(0, TAB_LIMIT).filter(group => typeof group?.tab_id === 'string' && typeof group.label === 'string' && group.label)
      .map(({ tab_id, label }) => ({ tab_id, label: label.slice(0, 64) }));
    if(this.restoring&&!restore)return;
    const labels = new Map();
    for (const { tab_id, label } of this.savedGroups) {
      const target = this.tabs.get(tab_id)?.target_id;
      if (target && typeof label === "string" && label) labels.set(label, [...(labels.get(label) ?? []), target]);
    }
    // A card asking the person to act in one of an agent's Tabs marks that agent's group (not saved: it follows the cards).
    this.groupNeeding = new Set(groups.filter(group => group?.needs_person === true && typeof group.label === 'string').map(group => group.label.slice(0, 64)));
    this.groupLabels = labels;
    await this.applyTabGroups();
    if (!this.restoring && !this.stopping) await this.save();
  }
  // Each agent's group carries its status dot, and a spinner while the agent acts in one of its Tabs.
  async applyTabGroups() {
    const labels = this.groupLabels ?? new Map();
    const busy = [...labels].filter(([, targets]) => [...this.agentBusy.keys()].some(id => targets.includes(this.tabs.get(id)?.target_id)));
    await this.tabGroups?.sync([...labels].map(([label, target_ids]) => ({ label: label.slice(0, 64), target_ids, mark: this.groupNeeding?.has(label) ? NEEDS_MARK : busy.some(([name]) => name === label) ? SPINNER[this.spin % SPINNER.length] : IDLE_MARK })));
  }
  noteAgentBusy(tabId, delta) {
    const had = this.agentBusy.has(tabId);
    const count = (this.agentBusy.get(tabId) ?? 0) + delta;
    if (count > 0) this.agentBusy.set(tabId, count); else this.agentBusy.delete(tabId);
    if (had && count <= 0 && !this.turnUsesTab(tabId)) this.releaseIdleAgentTab(tabId);
    if (this.agentBusy.size && !this.spinner) {
      this.spinner = setInterval(() => {
        this.spin++;
        if (!this.agentBusy.size) { clearInterval(this.spinner); this.spinner = null; }
        void this.applyTabGroups().catch(() => {});
      }, 400);
      this.spinner.unref?.();
    }
  }
  // MP-11: fail-closed second layer behind the kernel's managed policies: a Tab that
  // still reaches a blocked scheme is closed unless it shows the policy's own refusal
  // (Chrome's error document). Downloads are allowed (Miguel 2026-10-15).
  async lockdown(connection) {
    if (this.chromium.policy === "unavailable" && !this.policyWarned) {
      this.policyWarned = true;
      process.stderr.write("MP-11: kernel browser managed policies unavailable (no private namespace: run the Setup system step install-root.sh, which installs the kernel browser launcher and its AppArmor profile); only the CDP lockdown applies\n");
    }
    this.lockdownOff?.();
    this.lockdownOff = connection.subscribe(message => {
      // Protocol 556: the same subscription wakes parked state reads (a Tab or document changed).
      if (stateChangingEvent(message, connection)) this.stateSignal.notify();
      const info = message?.params?.targetInfo;
      if (!["Target.targetCreated", "Target.targetInfoChanged"].includes(message?.method) || info?.type !== "page") return;
      if (blockedUrl(info.url)) void this.closeBlocked(connection, info.targetId);
    });
  }
  async closeBlocked(connection, targetId) {
    try {
      const { sessionId } = await connection.send("Target.attachToTarget", { targetId, flatten: true });
      try { if (/^chrome-error:/.test((await connection.send("DOM.getDocument", { depth: 0 }, sessionId)).root?.documentURL ?? "")) return; }
      finally { await connection.send("Target.detachFromTarget", { sessionId }).catch(() => {}); }
    } catch {}
    await connection.send("Target.closeTarget", { targetId }).catch(() => {});
  }
  // MP-08/MP-10 (BROWSER-UX-14): the keepalive is a popup window (no tab strip; Chrome never adds Tabs
  // to it), so the native tab strip shows only the person's Tabs, in their own tabbed window.
  async openKeepalivePopup(connection, opener, known, windowName) {
    const { sessionId } = await connection.send("Target.attachToTarget", { targetId: opener, flatten: true });
    try {
      const opened = await connection.send("Runtime.evaluate", {
        expression: `!!window.open('about:blank', '${windowName}', 'popup,width=64,height=64,left=0,top=0')`,
        userGesture: true,
        returnByValue: true,
      }, sessionId);
      if (opened?.exceptionDetails || opened?.result?.value === false) return null;
      for (let attempt = 0; attempt < 40; attempt++) {
        const { targetInfos = [] } = await connection.send("Target.getTargets");
        const candidates = targetInfos.filter(target =>
          target.type === "page"
          && !known.has(target.targetId)
          && (!target.url || target.url === "about:blank")
        );
        const popup = candidates.find(target => target.openerId === opener)
          ?? candidates.find(target => !target.openerId);
        if (popup) return popup.targetId;
        await delay(25);
      }
      return null;
    } finally {
      await connection.send("Target.detachFromTarget", { sessionId }).catch(() => {});
    }
  }
  async openKeepalive(connection, pages) {
    const opener = pages.find(target => target.url === "about:blank")?.targetId
      ?? (await connection.send("Target.createTarget", { url: "about:blank" })).targetId;
    const known = new Set([...pages.map(target => target.targetId), opener]);
    const popup = await this.openKeepalivePopup(connection, opener, known, "chariox-keepalive");
    if (!popup) throw new Error("MD-2: browser keepalive window unavailable");
    return popup;
  }
  async replaceKeepalive(connection) {
    const { targetInfos = [] } = await connection.send("Target.getTargets");
    const known = new Set(targetInfos.filter(target => target.type === "page").map(target => target.targetId));
    const opener = (await connection.send("Target.createTarget", { url: "about:blank", background: true })).targetId;
    known.add(opener);
    // Pause popup folding only when tabGroups confirms it; otherwise a new popup could be folded into a normal window.
    let foldingPaused = !this.tabGroups?.keepalive;
    if (this.tabGroups?.keepalive) {
      try { await this.tabGroups.keepalive(null); foldingPaused = true; } catch {}
    }
    let popup = null;
    if (foldingPaused) {
      try { popup = await this.openKeepalivePopup(connection, opener, known, "_blank"); } catch {}
    }
    const targetId = popup ?? opener;
    await this.tabGroups?.keepalive?.(targetId)?.catch(() => {});
    if (popup) {
      await connection.send("Target.closeTarget", { targetId: opener }).catch(() => {});
      await this.settleKeepaliveWindow(connection, popup);
    }
    return targetId;
  }
  // A relaunched Chrome opens a popup where the profile's last popup window was (its saved popup placement), not at
  // the size asked for: the keepalive came up full size, focused and on top of the person's window. Every Tab in that
  // window was then hidden, so a page popup folded into it never painted (screenshots failed, views stopped). The
  // keepalive is internal: keep it small and minimized, under the person's window.
  async settleKeepaliveWindow(connection, targetId) {
    try {
      const { windowId } = await connection.send("Browser.getWindowForTarget", { targetId });
      if (!Number.isSafeInteger(windowId)) return;
      // Verify isolation against every live page/app target (including background App tabs and concurrent targets)
      // and fail closed if any target's window cannot be confirmed distinct.
      // Targets just closed by Target.closeTarget can linger briefly in Target.getTargets() while tearing down;
      // retry briefly on transient per-target lookup failures so a closing target never leaves the keepalive full-size.
      for (let attempt = 0; attempt < 5; attempt++) {
        const { targetInfos } = await connection.send("Target.getTargets");
        if (!Array.isArray(targetInfos)) return;
        let transientLookupError = false;
        for (const other of targetInfos) {
          if (other.targetId === targetId || (other.type !== "page" && other.type !== "app")) continue;
          let found;
          try { found = await connection.send("Browser.getWindowForTarget", { targetId: other.targetId }); }
          catch { transientLookupError = true; break; }
          if (!Number.isSafeInteger(found?.windowId) || found.windowId === windowId) return;
        }
        if (!transientLookupError) {
          await connection.send("Browser.setWindowBounds", { windowId, bounds: { windowState: "normal" } });
          await connection.send("Browser.setWindowBounds", { windowId, bounds: { left: 0, top: 0, width: 64, height: 64 } });
          await connection.send("Browser.setWindowBounds", { windowId, bounds: { windowState: "minimized" } });
          return;
        }
        if (attempt < 4) await delay(40);
      }
      this.timing('keepalive_window_unsettled', timestamp());
    } catch { this.timing('keepalive_window_unsettled', timestamp()); }
  }
  // MP-08/MP-10/MP-11: native page density applies to the private display
  // only; the owned Computer desktop stays at its 1x X11 density.
  viewport() { return hostViewport(!this.chromium.desktop && (featureOn('CHARIOX_KERNEL_BROWSER_DISPLAY') || featureOn('CHARIOX_KERNEL_BROWSER_MIRROR'))); }
  // Protocol 560/168: a viewer narrower than the canonical desktop gets the Tab laid out at its own size.
  // The newest subscription owns the layout until an explicit shared-window resize takes precedence; null restores the canonical page.
  pageSize(tabId) { const l = this.layouts.get(tabId); return l ? { width: l.width, height: l.height } : { width: geometry.width, height: geometry.height }; }
  noteLayout(tabId, before) { const now = this.pageSize(tabId); if (now.width !== before.width || now.height !== before.height) { this.layoutRevisions.set(tabId, this.layoutRevision(tabId) + 1); this.timing?.event?.('page_layout_changed', { width_delta: now.width - before.width, height_delta: now.height - before.height }); this.mirror?.v2?.layoutChanged?.(tabId); } }
  layoutRevision(tabId) { return this.layoutRevisions.get(tabId) ?? 0; }
  async setLayout(tab, subscriptionId, layout, prefetchedNative) {
    if(subscriptionId!=='resize'&&this.layouts.get(tab.tab_id)?.subscriptionId==='resize')return;
    if(this.chromium.desktop) {
      let native;
      try { native=await (prefetchedNative ?? this.browser.nativeViewport?.(tab.target_id)); }
      catch (error) {
        if (isTransientTabGroupsError(error, { stale: this.tabs.get(tab.tab_id)?.target_id !== tab.target_id, connection: this.browser?.connection })) {
          throw new UserDomainRefusal('stale_reference');
        }
        throw error;
      }
      if(native?.target_id!==tab.target_id||![native?.width,native?.height].every(n=>Number.isSafeInteger(n)&&n>=2))throw new UserDomainRefusal('stale_reference');
      // The shared desktop includes Chrome's band and window decorations.
      // Emulation beyond its real page produces uncapturable canvas margins.
      const requested=layout??{width:this.viewport().css_width,height:this.viewport().css_height};
      layout={width:Math.min(requested.width,2*Math.floor(native.width/2)),height:Math.min(requested.height,2*Math.floor(native.height/2))};
    }
    const before = this.pageSize(tab.tab_id);
    await this.browser.setLayout?.(tab.target_id, layout);
    if (layout) this.layouts.set(tab.tab_id, { ...layout, subscriptionId }); else this.layouts.delete(tab.tab_id);
    this.noteLayout(tab.tab_id, before);
  }

  // A restarted browser opens at its default size. The viewer that sized it before would resize it again right after it
  // attached, and that re-snapshots the page it is typing into. Give the window that size again before anyone attaches,
  // targeting the active front Tab rather than Tab 0.
  async restoreWindowLayout(layout, signal) {
    const tab = (this.pendingActive?.tab_id ? this.tabs.get(this.pendingActive.tab_id) : null)
      ?? (this.activeTarget ? [...this.tabs.values()].find(entry => entry.target_id === this.activeTarget) : null)
      ?? [...this.tabs.values()].find(t => !this.isDeferredUnloaded(t.tab_id))
      ?? this.tabs.values().next().value;
    if (!tab || !Number.isSafeInteger(layout?.width) || !Number.isSafeInteger(layout?.height)) return;
    // Not restoring it changes nothing but speed: the next viewer resizes the window as it always did.
    // The restored tab is still about:blank and gets its first frame by loading, so skip the drawn-frame wait.
    try { await resizeBrowserPage(this, tab, { width: layout.width, height: layout.height, generation: this.generation }, signal, { waitForFrame: false }); }
    catch { this.timing('window_layout_restore_failed', timestamp()); }
  }

  releaseLayout(tabId, subscriptionId) {
    if (this.layouts.get(tabId)?.subscriptionId !== subscriptionId) return;
    const before = this.pageSize(tabId);
    if (this.windowLayout) {
      const layout = { width: this.windowLayout.width, height: this.windowLayout.height };
      this.layouts.set(tabId, { ...layout, subscriptionId: 'resize' });
      this.noteLayout(tabId, before);
      const tab = this.tabs.get(tabId);
      return tab && (before.width !== layout.width || before.height !== layout.height)
        ? this.browser.setLayout?.(tab.target_id, layout).catch(() => {}) : undefined;
    }
    this.layouts.delete(tabId);
    this.noteLayout(tabId, before);
    const tab = this.tabs.get(tabId);
    return tab ? this.browser.setLayout?.(tab.target_id, null).catch(() => {}) : undefined;
  }
  // MP-08/MP-11: on the owned Computer desktop the Browser window is the
  // visible one, and an emulated density leaves it unbindable (withheld):
  // drop a tab's viewer emulation with its last Browser viewer or mirror.
  async releaseTabScale(tabId) {
    if(!this.chromium.desktop||!this.scales.has(tabId))return;
    if([...this.displays.values()].some(s=>s.tab_id===tabId&&s.source_kind!=='desktop')||[...this.mirror.streams.values()].some(s=>s.tab_id===tabId))return;
    this.scales.delete(tabId);
    // A viewer-sized window owns the viewport: a release that runs late (it no longer holds the backend lock) must not clear it.
    const tab=this.tabs.get(tabId);if(!tab||this.windowLayout)return;
    try{await this.browser.clearViewport(tab.target_id);}catch{}
  }
  async closeCompositors(tabId, { detachOnly = false } = {}) {
    const entries=[];
    for(const [id,entry] of this.compositors)if(tabId===undefined||id===tabId){this.compositors.delete(id);entries.push(entry);}
    if(!entries.length)return;
    const closing=Promise.all(entries.map(async entry=>{
      await entry.ready.catch(()=>null);
      await entry.source?.close().catch(error=>{this.displayTeardownErrors.push(error);this.timing('display_teardown_failed',timestamp());});
    })).finally(()=>this.displayTeardowns.delete(closing));
    this.displayTeardowns.add(closing);
    if(!detachOnly)await closing;
  }
  async closeRegionScreencasts(tabId) {
    if (!this.regionScreencasts?.size) return;
    this.regionScreencastClosing ??= new Map();
    const pending = [];
    for (const [id, entry] of [...this.regionScreencasts]) {
      if (tabId !== undefined && id !== tabId) continue;
      this.regionScreencasts.delete(id);
      const prev = this.regionScreencastClosing.get(id) ?? Promise.resolve();
      const closing = prev.then(() => entry.source.close().catch(() => {})).finally(() => {
        if (this.regionScreencastClosing.get(id) === closing) this.regionScreencastClosing.delete(id);
      });
      this.regionScreencastClosing.set(id, closing);
      pending.push(closing);
    }
    if (pending.length) await Promise.all(pending);
  }
  async closeSpareRegionEncoder() {
    const spare = this.spareRegionEncoder;
    if (!spare) return;
    this.spareRegionEncoder = null;
    clearTimeout(spare.timer);
    await spare.encoder?.close?.().catch(() => {});
  }
  // MP-08/MP-10: one fixed-label diagnostic per change of native refusal scope.
  nativeScope(reason){if(this.nativeScopeReason!==reason){this.nativeScopeReason=reason;if(reason)this.timing('native_unavailable_scope '+reason,timestamp());}}
  // R1: a region of a browser without its own display is a crop of its Tab's raw region screencast (orch14 decision 11-22 under
  // AGENTS.md "Secrets and agents"): one per Tab, shared by its regions, kept while one of them uses it. The whole-tab fallback
  // keeps its own attested, protected-screenshot compositor.
  async screencastFor(tab,scale) {
    this.regionScreencasts??=new Map();
    this.regionScreencastClosing??=new Map();
    const takeOrRetire=()=>{
      const current=this.regionScreencasts.get(tab.tab_id);
      if(!current)return null;
      const size=this.pageSize(tab.tab_id);
      const samePageSize=current.source?.width===size.width*current.scale&&current.source?.height===size.height*current.scale;
      if(current.document===tab.document_id&&current.scale===scale&&samePageSize&&current.source.valid())return current;
      // Only a live same-document, same-size screencast with active users refuses a conflicting scale; a prior document,
      // resized viewport, or already-fenced source can no longer serve the new geometry, so replace it cleanly.
      if(current.users&&current.document===tab.document_id&&samePageSize&&current.source.valid())throw new UserDomainRefusal('stale_reference','region_retired');
      this.regionScreencasts.delete(tab.tab_id);
      const prev=this.regionScreencastClosing.get(tab.tab_id)??Promise.resolve();
      const closing=prev.then(()=>current.source.close().catch(()=>{})).finally(()=>{if(this.regionScreencastClosing.get(tab.tab_id)===closing)this.regionScreencastClosing.delete(tab.tab_id);});
      this.regionScreencastClosing.set(tab.tab_id,closing);
      return null;
    };
    let entry=takeOrRetire();
    if(!entry){
      const [{connection,sessionId},{RegionScreencast,screencastProtected}]=await Promise.all([this.browser.resolvePageTarget(tab.target_id),import('./kernel-browser-screencast-region.mjs')]);
      entry=takeOrRetire();
      if(!entry){
        const policy=this.protection,generation=this.generation;
        const source=new RegionScreencast({connection,sessionId,tab,width:this.pageSize(tab.tab_id).width*scale,height:this.pageSize(tab.tab_id).height*scale,policy,timing:this.timing,
          allowed:p=>this.protection===p&&!screencastProtected(this,tab,p)&&this.generation===generation});
        const prior=this.regionScreencastClosing.get(tab.tab_id)??Promise.resolve();
        entry={source,document:tab.document_id,scale,users:0,ready:prior.then(()=>source.start()).catch(()=>null)};
        this.regionScreencasts.set(tab.tab_id,entry);
      }
    }
    entry.users++;
    let released=false;
    return {source:entry.source,ready:entry.ready.then(source=>{if(!source)throw new UserDomainRefusal('stale_reference','region_retired');return source;}),
      release:async()=>{
        if(released)return;released=true;
        if(--entry.users===0&&this.regionScreencasts.get(tab.tab_id)===entry){this.regionScreencasts.delete(tab.tab_id);await entry.source.close();}
      }};
  }
  async compositorFor(tab,stream) {
    if(stream.regionSource)return stream.regionSource;
    // MP-08/MP-10/MP-11: mirror capture/input never loads the video backend.
    const {LinuxCapture,selectNativeCapture} = await import('./kernel-browser-native.mjs');
    const {CompositorSource} = await import('./kernel-browser-compositor.mjs');
    const scope=stream.codec==='png'?'png_codec':this.protection.unknown?'protection_policy':null;
    if(scope){this.nativeScope(scope);return null;}
    let entry=this.compositors.get(tab.tab_id);
    // MP-11: a refused attestation (animated page, caret) costs a lease and two
    // protected captures. Retry it per document/policy after a doubling backoff.
    const refusals=entry?.document===tab.document_id&&entry.policy===this.protection?entry.refusals??0:0;
    if(refusals&&performance.now()<entry.retryAt)return null;
    // MP-08/MP-10: a CDP fallback after a refused native start retries native
    // with backoff (nativeRetryDelayMs) for the same document.
    const pageSize=this.pageSize(tab.tab_id),expectedW=pageSize.width*stream.device_scale_factor,expectedH=pageSize.height*stream.device_scale_factor;
    const retry=this.nativeRetryAt?.get(tab.tab_id),retryNative=entry&&!(entry.source instanceof LinuxCapture)&&retry?.document===tab.document_id&&performance.now()>=retry.at;
    const sizeChanged=entry&&entry.source instanceof CompositorSource&&(entry.source.width!==expectedW||entry.source.height!==expectedH);
    if(entry&&(entry.document!==tab.document_id||entry.source?.closed||retryNative||sizeChanged)){await this.closeCompositors(tab.tab_id);entry=null;}
    if(!entry){
      const {connection,sessionId}=await this.browser.resolvePageTarget(tab.target_id);
      const policy=this.protection,generation=this.generation;
      // MP-08/MP-10: a refused native start is retried on the backoff, not per credit.
      const retryAt=this.nativeRetryAt?.get(tab.tab_id);
      let source=retryAt?.document===tab.document_id&&performance.now()<retryAt.at?null:await selectNativeCapture({display:this.h264?this.chromium.display:undefined,refused:reason=>this.nativeScope(reason),create:async()=>{
        // MP-08/MP-10/MP-11: one tab owns the window. A live native viewer on
        // another tab keeps it; otherwise retire other native sources and claim
        // the foreground before the source brings this tab to front.
        const holder=this.foreground.tab;
        if(holder&&holder!==tab.tab_id&&[...this.displays.values()].some(s=>s.tab_id===holder&&s.expires>Date.now())&&this.compositors.get(holder)?.source instanceof LinuxCapture){this.nativeScope('foreground_busy');throw Error('native foreground busy');}
        // Row 665: a background Tab must not steal Chrome's single window away from another watched Tab.
        if(await this.isBackgroundTab(tab)&&[...this.tabs.values()].some(other=>other.tab_id!==tab.tab_id&&this.isTabWatched(other.tab_id))){this.nativeScope('foreground_busy');throw Error('native foreground busy');}
        for(const id of [...this.compositors.keys()])if(id!==tab.tab_id&&this.compositors.get(id)?.source instanceof LinuxCapture)await this.closeCompositors(id);
        if(this.displayTeardowns.size)await Promise.all([...this.displayTeardowns]);
        const claim=this.foreground.claim(tab.tab_id);
        this.nativeScope(null);
        const layoutRevision=this.layoutRevision(tab.tab_id),windowLayout=this.windowLayout;
        const source=new LinuxCapture({size:this.pageSize(tab.tab_id),pageWindow:this.layouts.get(tab.tab_id)?.subscriptionId==='resize'?async()=>{await this.chromeWindows.resolve();return this.chromeWindows.current().tabbed}:undefined,display:this.chromium.display,pid:this.chromium.browserPid,connection,sessionId,tab,scale:stream.device_scale_factor,hostScale:this.chromium.scale??1,policy,browser:this.browser,frames:frameId=>this.browser.frameSession?.(frameId,connection),screenshot:()=>this.displayScreenshot(tab,null,false),allowed:p=>this.windowLayout===windowLayout&&this.layoutRevision(tab.tab_id)===layoutRevision&&this.foreground.holds(tab.tab_id,claim)&&this.protection===p&&!p.unknown&&this.generation===generation,timing:this.timing});
        // Review #1016 P1: Tab switches outside the browser's own paths (the Computer surface's
        // Ctrl+Tab) do not reconcile. Every readback is re-admitted against the live active Tab.
        source.validateCurrent=()=>this.nativeFront(tab);
        try{return await source.start();}
        catch(error){
          const attempts=retryAt?.document===tab.document_id?retryAt.attempts+1:1;
          (this.nativeRetryAt??=new Map()).set(tab.tab_id,{document:tab.document_id,attempts,at:performance.now()+nativeRetryDelayMs(attempts)});throw error;
        }
        // The start fits Chrome's window to the page, also when it then refuses. The band's own capture
        // retires on that resize, so no live band may be left to notice it: rebind from the owner's inventory.
        finally{this.chromeWindows.resolve().catch(()=>{});}
      }});
      const unprotectedRaw=!policy.unknown&&!policy.values.length&&!policy.targets.length&&!this.browser?.fillTargets?.size;
      source??=new CompositorSource({connection,sessionId,tab,scale:stream.device_scale_factor,policy,timing:this.timing,width:expectedW,height:expectedH,format:'jpeg',unprotectedRaw,acquire:()=>this.sampleLane(tab).run('input',()=>this.browser.inputCapture.hold(connection,sessionId)),
        screenshot:clip=>this.displayScreenshot(tab,clip),protect:unprotectedRaw?null:()=>this.displayScreenshot(tab),allowed:p=>this.protection===p&&!p.unknown&&!p.values.length&&!p.targets.length&&!this.browser?.fillTargets?.size&&this.generation===generation});
      // A credit still in flight for a removed display starts no compositor: nothing would stop it.
      if(this.displays.get(stream.subscription_id)!==stream){if(source instanceof LinuxCapture)await source.close();return null;}
      const created={source,document:tab.document_id,policy};
      created.ready=source instanceof LinuxCapture?Promise.resolve(source):source.start().catch(()=>{created.refusals=refusals+1;created.retryAt=performance.now()+Math.min(30_000,1000*2**refusals);return null;});
      entry=created;this.compositors.set(tab.tab_id,entry);
    }
    return await entry.ready;
  }
  // Row 548: launches that keep failing may fail on state this Chromium object (its owned desktop and the children it knows) built up;
  // the next launch starts from a new one. It queues behind the lifecycle lock, so it never replaces a Chromium that is starting or stopping.
  rebuildChromium() {
    if (!this.chromiumFactory) return null;
    lifecycleLog('chromium_rebuild after repeated launch failures');
    return this.serial(async () => {
      await this.stopNow({ recovering: true }).catch(() => {});
      this.stopped = false;
      this.chromium = this.chromiumFactory();
      if (this.chromium.desktop) this.chromium.desktop.browser = () => this.browser;
    }).catch(() => {});
  }
  // Row 691: Chrome restores saved popups by URL without window.opener (postMessage and window.close()
  // silently do nothing). A restored popup has no live Chrome opener_target_id, whereas a popup in a
  // running Chrome (including across a hot reload where Chrome stays live) keeps its live opener_target_id.
  restoredOpenerId(tabId) {
    const entry = this.restoredOpeners.get(tabId);
    return typeof entry === "string" ? entry : entry?.openerTabId ?? null;
  }
  openerLostOnRestart(tabOrId) {
    const tab = typeof tabOrId === "string" ? this.tabs.get(tabOrId) : tabOrId;
    if (!tab || !this.restoredOpeners.has(tab.tab_id)) return false;
    const hasLiveOpener = typeof tab.opener_target_id === "string"
      && [...this.tabs.values()].some(other => other.target_id === tab.opener_target_id);
    return !hasLiveOpener;
  }
  interruptedPopupForOpener(openerTabId, { generation } = {}) {
    for (const [popupId, entry] of this.restoredOpeners) {
      const savedOpenerId = typeof entry === "string" ? entry : entry?.openerTabId;
      if (savedOpenerId !== openerTabId) continue;
      if (typeof entry === "object" && entry !== null) {
        if (entry.openerReported === true) continue;
        if (typeof entry.generation === "number") {
          if (entry.generation !== this.generation) continue;
          if (typeof generation === "number" && generation >= entry.generation) continue;
        }
      }
      const popup = this.tabs.get(popupId);
      if (popup && this.openerLostOnRestart(popup)) return popup;
    }
    return null;
  }
  acknowledgeInterruptedOpener(openerTabId) {
    for (const [popupId, entry] of this.restoredOpeners) {
      const savedOpenerId = typeof entry === "string" ? entry : entry?.openerTabId;
      if (savedOpenerId !== openerTabId) continue;
      if (typeof entry === "object" && entry !== null) entry.openerReported = true;
      else this.restoredOpeners.set(popupId, { openerTabId: savedOpenerId, openerReported: true });
    }
  }
  // Row 548 / Row 691: Chrome knows a Tab's opener only for the browser that opened it; a restored popup
  // keeps the opener_tab_id its snapshot saved and marks that its live window.opener was lost on cold restart.
  restoredOpener(tabId, tabIds) {
    const opener = this.restoredOpenerId(tabId);
    if (!opener) return {};
    return {
      ...([...tabIds.values()].includes(opener) ? { opener_tab_id: opener } : {}),
      opener_lost_on_restart: true,
      popup_interrupted_reason: POPUP_OPENER_LOST_REASON,
    };
  }
  // Row 548: the pointer buttons of one Tab, released without touching the browser. Best effort: a Tab already gone has nothing held.
  async releaseTabInput(tab) {
    const { connection, sessionId } = await this.browser.resolvePageTarget(tab.target_id);
    await Promise.allSettled(["left", "middle", "right"].map(button => connection.send("Input.dispatchMouseEvent", { type: "mouseReleased", x: 0, y: 0, button, buttons: 0, clickCount: 0 }, sessionId)));
  }
  // MP-08 (row 548): a browser start and a stop (an owner's, or a reset after a failed input) never overlap. They share the desktop,
  // the Tab registry and the CDP client; a stop that ran beside a restart removed the new X server's directory.
  serial(operation) {
    const run = this.lifecycle.then(operation);
    this.lifecycle = run.catch(() => {});
    return run;
  }
  stop({ recovering = false, preserveDesktop = false } = {}) {
    // An owner's stop disarms recovery at once, so a start queued behind it is refused rather than racing it.
    if (!recovering) this.recovery?.stop();
    return this.serial(() => this.stopNow({ recovering, preserveDesktop }));
  }
  // A reset belongs to the browser that failed. Once it holds the lock that browser may be gone and a newer one running: that one stays.
  resetBrowser(browser, label) {
    return this.serial(async () => { if (!this.isBrowserLive(browser)) return; lifecycleLog(label); await this.stopNow({ recovering: true }); });
  }
  async snapshotTabHistories() {
    const browser = this.browser;
    if (!browser) return;
    await Promise.allSettled([...this.tabs.values()].map(async tab => {
      const deferred = this.webBotAuthRestoreUrls.has(tab.tab_id) || this.deferredRestoreTabs.has(tab.tab_id);
      if (deferred) {
        this.tabHistory.observe(tab.tab_id, null, { deferred: true });
        return;
      }
      const { connection, sessionId } = await browser.resolvePageTarget(tab.target_id);
      const history = await connection.send("Page.getNavigationHistory", {}, sessionId);
      const current = Array.isArray(history?.entries) && Number.isInteger(history.currentIndex)
        ? history.entries[history.currentIndex] : null;
      if (typeof current?.url === "string" && current.url && (current.url !== "about:blank" || !tab.url || tab.url === "about:blank")) tab.url = current.url;
      this.tabHistory.observe(tab.tab_id, history, { deferred: false });
    }));
  }
  clearFormDraftTimers() {
    if (this.formDraftTimers) {
      for (const timer of this.formDraftTimers.values()) clearTimeout(timer);
      this.formDraftTimers.clear();
    }
    if (this.formDraftRestoreTimers) {
      for (const timer of this.formDraftRestoreTimers) clearTimeout(timer);
      this.formDraftRestoreTimers.clear();
    }
    this.formDraftRestoreTasks?.clear();
  }
  async snapshotTabFormDraft(tab, browser = this.browser) {
    if (!tab || !browser || !this.isBrowserLive(browser) || this.restoring || this.protection.unknown) return false;
    if (this.quarantinedRestoreUrls.has(tab.tab_id) || this.webBotAuthRestoreUrls.has(tab.tab_id)) return false;
    if (this.secretFilledDocs.get(tab.tab_id) === tab.document_id) {
      return this.formDrafts.delete(tab.tab_id);
    }
    try {
      const { connection, sessionId } = await browser.resolvePageTarget(tab.target_id);
      const reply = await withinMs(connection.send("Runtime.evaluate", {
        expression: CAPTURE_FORM_DRAFTS_EXPRESSION,
        returnByValue: true,
      }, sessionId), 400);
      const value = reply?.result?.value;
      if (!value || typeof value !== "object" || !Array.isArray(value.fields)) return false;
      const pageUrl = typeof value.url === "string" && value.url ? value.url : tab.url;
      // Do not overwrite a still-pending restore draft while the restored document is still blank or loading.
      if (this.formDrafts.pendingFor(tab.tab_id) && (pageUrl === "about:blank" || value.readyState === "loading")) {
        return false;
      }
      return this.formDrafts.observe(tab.tab_id, pageUrl, value.fields, {
        documentId: tab.document_id ?? null,
        protectedValues: this.protection.values,
      });
    } catch {
      return false;
    }
  }
  async snapshotTabFormDrafts() {
    const browser = this.browser;
    if (!browser || !this.isBrowserLive(browser)) return;
    await Promise.allSettled([...this.tabs.values()].map(tab => this.snapshotTabFormDraft(tab, browser)));
  }
  scheduleFormDraftCheckpoint(tabId) {
    if (!tabId || !this.browser || !this.isBrowserLive() || this.stopping) return;
    const existing = this.formDraftTimers.get(tabId);
    if (existing) clearTimeout(existing);
    const generation = this.generation;
    const timer = setTimeout(() => {
      this.formDraftTimers.delete(tabId);
      if (this.generation !== generation || this.stopping || !this.isBrowserLive()) return;
      const tab = this.tabs.get(tabId);
      if (!tab) return;
      void this.snapshotTabFormDraft(tab).then(changed => {
        if (changed && this.generation === generation && !this.stopping) return this.save();
      }).catch(() => {});
    }, this.formDraftCheckpointMs);
    timer.unref?.();
    this.formDraftTimers.set(tabId, timer);
  }
  scheduleFormDraftRestore(tabId, generation) {
    if (!tabId || this.formDraftRestoreTasks.has(tabId) || this.isDeferredUnloaded(tabId)) return;
    this.formDraftRestoreTasks.add(tabId);
    const pause = ms => new Promise(resolve => {
      const timer = setTimeout(() => { this.formDraftRestoreTimers.delete(timer); resolve(); }, ms);
      timer.unref?.();
      this.formDraftRestoreTimers.add(timer);
    });
    const run = async () => {
      const waits = [50, 100, 150, 250, 400, 500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 500, 500];
      let completeNoMatch = 0;
      for (const waitMs of waits) {
        if (this.generation !== generation || this.stopping || !this.isBrowserLive() || this.protection.unknown) return;
        const draft = this.formDrafts.pendingFor(tabId);
        const tab = this.tabs.get(tabId);
        if (!draft || !tab) return;
        try {
          const { connection, sessionId } = await this.browser.resolvePageTarget(tab.target_id);
          const reply = await withinMs(connection.send("Runtime.evaluate", {
            expression: buildRestoreFormDraftsExpression(draft),
            returnByValue: true,
          }, sessionId), 500);
          const outcome = reply?.result?.value;
          const committedDocId = normalizeDraftUrl(tab.url) === draft.url ? (tab.document_id ?? null) : null;
          if (outcome?.status === "applied") {
            this.formDrafts.markFieldsRestored(tabId, draft.indices, committedDocId);
            if (!this.formDrafts.pendingFor(tabId)) return;
            completeNoMatch = 0;
          } else if (outcome?.status === "partial") {
            const matchedOriginal = Array.isArray(outcome.matchedIndices)
              ? outcome.matchedIndices.map(i => draft.indices[i]).filter(Number.isInteger)
              : [];
            if (matchedOriginal.length) {
              this.formDrafts.markFieldsRestored(tabId, matchedOriginal, committedDocId);
              if (!this.formDrafts.pendingFor(tabId)) return;
              completeNoMatch = 0;
            }
          } else if (outcome?.status === "url_mismatch" && outcome.currentUrl && outcome.currentUrl !== "about:blank") {
            this.formDrafts.clearPendingRestore(tabId, { drop: true });
            void this.save().catch(() => {});
            return;
          } else if (outcome?.status === "no_match" && outcome.readyState === "complete") {
            completeNoMatch++;
            if (completeNoMatch >= 6) {
              this.formDrafts.clearPendingRestore(tabId);
              return;
            }
          }
        } catch {
          // Tab target may still be attaching or navigating; retry within the bounded schedule.
        }
        await pause(waitMs);
      }
      if (this.generation === generation) this.formDrafts.clearPendingRestore(tabId);
    };
    void run().finally(() => { this.formDraftRestoreTasks.delete(tabId); });
  }
  async stopNow({ recovering = false, preserveDesktop = false } = {}) {
    this.clearKeychainNavWaiting();
    this.keychainWaitingError = null;
    this.keychainPausedConnection = null;
    if (this.stopped && !this.browser && !this.chromium?.child && !this.chromium?.desktop?.isLive?.()
        && !this.displays.size && !this.displayTeardowns.size && !this.compositors.size
        && !this.regionScreencasts?.size && !this.spareRegionEncoder
        && !this.displayTeardownErrors.length
        && !this.desktopDisplay?.streams?.()?.length && !this.nativeComputer?.keyboard && !this.nativeComputer?.clipboard) {
      if (!recovering) this.recovery?.stop();
      return { state: "stopped", generation: this.generation, tabs: [] };
    }
    this.stopping = true;
    try {
      lifecycleLog(recovering ? 'browser_stop recovering' : 'browser_stop');
      let needSave = false;
      if (!recovering) {
        this.recovery?.stop();
        if (this.lastStartedAtMs !== null || this.lastCrashAtMs !== null || this.rapidCrashes > 0) {
          this.rapidCrashes = 0;
          this.lastStartedAtMs = null;
          this.lastCrashAtMs = null;
          this.pendingCrashExit = null;
          if (this.tabs.size) needSave = true;
        }
      } else if (!this.pendingCrashExit && this.browser && !this.isBrowserLive()) {
        // Row 1322: capture a mid-restore crash exit before chromium.stop() marks the launch as stopping
        // and clears this.browser, so the next recovery increments rapidCrashes and quarantines the tab.
        const prevExit = await this.chromium?.awaitExitInfo?.(250, this.browser.connection)
          ?? this.browserExitInfo(this.browser)
          ?? classifyBrowserExit({ cdpCloseReason: this.browser.connection?.closeReason ?? 'browser_process_gone' });
        if (prevExit && !this.browser.exitInfo) this.browser.exitInfo = prevExit;
        if (isCrashExit(prevExit)) this.pendingCrashExit = prevExit;
      }
      this.clearFormDraftTimers();
      if (this.browser && this.tabs.size > 0 && !this.restoring && this.isBrowserLive()) {
        await withinMs(Promise.all([this.snapshotTabHistories(), this.snapshotTabFormDrafts()]), 800);
        needSave = true;
      }
      if (needSave) await this.save().catch(() => {});
      this.busyInputs.retireAll(); // a stopped browser is not relaunched by an input that waited for its renderer
      await this.desktopDisplay.close();
      await Promise.all([...this.displays.values()].map(stream=>this.removeDisplay(stream)));
      await Promise.all(this.displayTeardowns);
      this.displayDocuments.clear();
      this.lockdownOff?.(); this.lockdownOff = null;
      this.stateSignal.notify();
      await this.closeCompositors();
      await this.closeRegionScreencasts();
      await this.closeSpareRegionEncoder();
      this.sampleLanes.clear();
      dropAsyncWheels(this.browser);

      this.nativeAccessibility.clear();
      this.popupEvidence.clear();
      // A dead X server can make release fail; retirement still destroys the
      // owned desktop before acknowledging stop.
      await this.nativeComputer.close().catch(() => { preserveDesktop = false; });
      await this.chromium.stop(this.browser?.connection, { preserveDesktop });
      this.mirror.clear();
      await this.audio.retireAll("browser_stopped"); this.sound.lost();
      this.displays.clear(); this.scales.clear(); this.pausedMedia.clear();
      this.tabGroups?.close?.();this.tabGroups=null;
      await this.browser?.close();
      await this.downloads.close();
      this.browser = null;
      this.keepaliveTarget = null;
      this.replacingKeepalive = null;
      this.keepaliveReplacements = 0;
      this.timing.flush?.();
      const errors=this.displayTeardownErrors.splice(0);
      if(errors.length)throw new AggregateError(errors,'MD-DISPLAY: owned display teardown failed');
      if (!preserveDesktop) this.stopped = true;
      return { state: "stopped", generation: this.generation, tabs: [] };
    } finally {
      this.stopping = false;
    }
  }
  visibleActiveTabId() {
    const matched = [...this.tabs.values()].find(tab => tab.target_id === this.activeTarget)?.tab_id ?? null;
    if (!this.pendingActive) return matched;
    // An input selection intent on the already-active tab is not switching tabs or restoring an App window.
    if (this.pendingActive.known && this.pendingActive.tab_id === matched) return matched;
    return null;
  }
  // MP-08/MP-10/MP-11: reconciles can overlap (a state poll beside input). They
  // apply in start order: an older observation reports the newer current tabs.
  tabState() {
    const active = this.visibleActiveTabId();
    this.header.update([...this.tabs.values()], active, this.browser, this.tabGroups);
    // MP-08: private creation evidence for the kernel, stripped before client projection.
    const _tab_creation_actions = this.popupEvidence.inventory([...this.tabs.values()]);
    const dialogs = this.pendingDialogs();
    // A popup names the Tab whose page opened it (never the CDP target id), so a window that shares this browser
    // can tell its own page's popup from one another window's page opened.
    const tabIds = new Map([...this.tabs.values()].map(tab => [tab.target_id, tab.tab_id]));
    return redactBrowserState({ state: "ready", generation: this.generation, _observation: this.observed, _tab_creation_actions,
      active_tab_id: active, downloads: this.downloads.state(), tabs: [...this.tabs.values()].map(({ target_id, opener_target_id, muted, audible, ...tab }) => ({
        ...tab,
        muted: Boolean(muted),
        audible: Boolean(audible) && !Boolean(muted),
        ...(tabIds.has(opener_target_id) ? { opener_tab_id: tabIds.get(opener_target_id) } : this.restoredOpener(tab.tab_id, tabIds)),
        ...this.header.read(tab),
        ...(this.deferredRestoreTabs.has(tab.tab_id) ? { url: this.deferredRestoreTabs.get(tab.tab_id).url, title: this.deferredRestoreTabs.get(tab.tab_id).title || this.deferredRestoreTabs.get(tab.tab_id).url, ...(this.isDeferredUnloaded(tab.tab_id) ? { deferred: true } : {}) } : {}),
        ...(this.webBotAuthRestoreUrls.has(tab.tab_id) ? { title: "Web Bot Auth restore requires an agent to resume this tab" } : {}),
        ...(this.quarantinedRestoreUrls.has(tab.tab_id) ? { title: "Tab held back after browser crash (reload to restore)" } : {}),
        ...(this.browser?.rendererRecovery?.isQuarantined?.(target_id) ? { title: "Tab crashed repeatedly (reload or navigate to restore)" } : {}),
      })), dialogs, viewport:this.viewport(), chrome_window: this.chromeWindow(),
      // MP-11: whether Chromium's managed policies apply, or only the kernel's CDP lockdown layer.
      browser_lockdown: this.chromium?.policy ?? null }, this.protection.values);
  }
  pendingDialogs() {
    const byTarget = new Map([...this.tabs.values()].map(tab => [tab.target_id, tab]));
    const currentDoc = targetId => this.browser?.documentIdsByTarget?.get(targetId);
    return (this.browser?.dialogDefaults?.pending(currentDoc) ?? []).flatMap(({ target_id, ...dialog }) => {
      const tab = byTarget.get(target_id);
      if (!tab || typeof dialog.document_id !== "string" || !dialog.document_id) return [];
      // A navigation can open a dialog before its first renderer observation.
      // The controller bound this opening to CDP's committed document.
      if (dialog.kind !== "save_password") tab.document_id = dialog.document_id;
      return [{ ...dialog, tab_id: tab.tab_id, generation: this.generation }];
    });
  }
  hasBlockingDialog() {
    return this.pendingDialogs().some(dialog => dialog.kind !== "save_password");
  }
  async readState({ signal } = {}) {
    if (this.hasBlockingDialog()) return this.tabState();
    const waiting = new AbortController();
    const cancel = () => waiting.abort();
    signal?.addEventListener('abort', cancel, { once: true });
    const dialog = async () => {
      let after = this.stateSignal.count;
      while (!waiting.signal.aborted) {
        if (this.hasBlockingDialog()) return this.tabState();
        after = await this.stateSignal.wait(after, 2000, waiting.signal);
      }
      // The observation won, or the request was cancelled.
      return new Promise(() => {});
    };
    const observation = async () => {
      if (this.chromium?.display && this.chromium.policy === 'managed') await this.chromeWindows?.heal?.();
      await this.chromeWindows?.refreshWarm?.();
      await this.chromeWindows?.refreshStale?.();
      return this.reconcile({ readOnly: true });
    };
    try { return await Promise.race([dialog(), observation()]); }
    finally { waiting.abort(); signal?.removeEventListener('abort', cancel); }
  }
  /** PERF_AUDIT 4.2.3 (protocol 540): a viewer that holds frames pushed before its registration
   * response asks for its first frame at registration; the kernel's relay pump starts there
   * instead of waiting for the viewer's first acknowledgement (one round trip per stream open). */
  async initialPush(command, result) {
    const stream = command.initial_push === true && this.displays.get(result?.subscription_id);
    if (stream) stream.initial_push = true;
    // H.264 was turned off while this stream was being made.
    if (result?.codec === 'avc1.420033' && !this.h264) { await this.removeDisplay(result.subscription_id); throw new UserDomainRefusal('stale_reference', 'display_retired'); }
    if (!command.focused_agent && !command._agent_input && typeof command.tab_id === 'string' && !this.isDeferredUnloaded(command.tab_id)) {
      await this.wakeForViewer(this.tabs.get(command.tab_id)?.target_id);
    }
    return result;
  }
  /** A display offer without H.264 while the owner has it off: every path below then picks another codec. */
  admittedOffer(command) {
    return this.h264 || command?.op !== 'display_subscribe' || !Array.isArray(command.codecs) ? command
      : { ...command, codecs: command.codecs.filter(codec => codec !== 'avc1.420033') };
  }
  warmNativeCodec() {
    if (!this.h264) return;
    const worker = nativeWorkerResource()?.executable;
    if (worker) warmNativeCodecEnvironment({ worker, environment: process.env });
  }
  /** Every running stream was made for the other setting: it ends here and its viewer opens a new one. */
  async setH264(h264) {
    if (this.h264 === h264) return;
    this.h264 = h264;
    if (h264) this.warmNativeCodec();
    await Promise.all([...this.displays.values()].map(stream => this.removeDisplay(stream)));
    await this.closeCompositors();
    this.nativeRetryAt = undefined;
    this.stateSignal.notify();
  }
  // MP-08/MP-10/MP-11 (BROWSER-UX-14): the band's window epoch (for a 519 BrowserChrome
  // subscription) and the Tab Chrome's own strip shows, as last observed by the kernel.
  chromeWindow() {
    const tabbed = this.chromeWindows?.bound?.tabbed;
    // MP-11: only the managed lockdown refuses fullscreen; without it no band is offered. The band is H.264 only.
    if (!this.h264 || !featureOn("CHARIOX_KERNEL_BROWSER_DISPLAY") || this.chromium?.policy !== "managed" || !(tabbed?.isBandCurrent ?? tabbed?.isCurrent)?.()) return null;
    // Protocol 530: the window's own popups (menus, omnibox dropdown, extension popups, bubbles).
    // MP-08/MP-10: restoring Apps temporarily focus their own windows. The
    // existing nullable selection stays unknown until restore settles; physical
    // input still checks the actual native target through activeTarget.
    return { window_generation: tabbed.window_generation, active_tab_id: this.visibleActiveTabId(), auxiliary: this.chromeWindows.auxiliaryState() };
  }
  async reconcile({readOnly=false,focusWindow=false}={}) {
    const browser = this.browser, generation = this.generation;
    const observation = ++this.observations;
    const keepaliveReplacementBefore = this.keepaliveReplacements;
    const keepaliveTargetBefore = this.keepaliveTarget;
    const stateOptions = await nativeStateObservationOptions(this, readOnly);
    const deferredTargetIds = new Set();
    for (const [id, tab] of this.tabs) {
      if (this.isDeferredUnloaded(id) && tab?.target_id) deferredTargetIds.add(tab.target_id);
    }
    const frozenTargetIds = readOnly && this.frozenTargets.size > 0 ? new Set(this.frozenTargets.keys()) : null;
    const reconcileOptions = deferredTargetIds.size > 0 || frozenTargetIds
      ? { ...(stateOptions ?? {}), ...(deferredTargetIds.size > 0 ? { deferredTargetIds } : {}), ...(frozenTargetIds ? { frozenTargetIds } : {}) }
      : stateOptions;
    let state;
    // MP-08/MP-10/MP-11 (BROWSER-UX-14): the kernel's Tabs keep their window's native tab
    // strip and omnibox (the browser_chrome band); the Room bar's fullscreen policy is not applied.
    // Restored pages can finish navigation between CDP document reads. Retry
    // only this observation, never the mutation that led to reconciliation.
    for (let attempt = 0; attempt < 3; attempt++) {
      try { state = await browser.reconcile(this.viewport(), reconcileOptions); break; }
      catch (error) {
        if (error.code !== "stale_document_reference" || attempt === 2) throw error;
        await delay(25);
      }
    }
    if (browser !== this.browser || generation !== this.generation) throw new BrowserActionError('browser_unavailable', 'MP-08: browser restarted; interrupted action was not replayed');
    // If keepalive replacement ran or is still running during this observation,
    // wait for it to finish and re-observe so a transient opener/popup snapshot
    // is never adopted as a user tab.
    if (this.replacingKeepalive?.generation === generation) {
      await this.replacingKeepalive.promise;
      if (browser !== this.browser || generation !== this.generation) throw new BrowserActionError('browser_unavailable', 'MP-08: browser restarted; interrupted action was not replayed');
      return this.reconcile({ readOnly, focusWindow });
    }
    if (this.keepaliveReplacements !== keepaliveReplacementBefore || this.keepaliveTarget !== keepaliveTargetBefore) {
      return this.reconcile({ readOnly, focusWindow });
    }
    if (observation < this.observed) return this.tabState();
    // Native address-bar navigation turns the initial blank target into a user
    // tab. Replace the reserve without taking focus before adopting that tab.
    // Concurrent reconciles share one replacement per keepalive target so a
    // second poll never opens an extra keepalive window.
    const keepaliveTarget = this.keepaliveTarget;
    const keepalive = keepaliveTarget ? state.tabs.find(tab => tab.target_id === keepaliveTarget) : null;
    if (keepalive && keepalive.url !== "about:blank") {
      this.keepaliveReplacements++;
      const pending = { targetId: keepaliveTarget, generation, promise: null };
      pending.promise = (async () => {
        const connection = await this.browser.ensureConnection();
        if (browser !== this.browser || generation !== this.generation) throw new BrowserActionError('browser_unavailable', 'MP-08: browser restarted; interrupted action was not replayed');
        const replacement = await this.replaceKeepalive(connection);
        if (browser !== this.browser || generation !== this.generation) throw new BrowserActionError('browser_unavailable', 'MP-08: browser restarted; interrupted action was not replayed');
        if (this.keepaliveTarget === keepaliveTarget) { this.sound.lost(); this.keepaliveTarget = replacement; }
        return replacement;
      })().finally(() => {
        if (this.replacingKeepalive === pending) this.replacingKeepalive = null;
      });
      this.replacingKeepalive = pending;
      await pending.promise;
      if (browser !== this.browser || generation !== this.generation) throw new BrowserActionError('browser_unavailable', 'MP-08: browser restarted; interrupted action was not replayed');
      return this.reconcile({ readOnly, focusWindow });
    }
    if (this.stopping || browser !== this.browser || generation !== this.generation) return this.tabState();
    this.observed = observation;
    const byTarget = new Map([...this.tabs.values()].map(tab => [tab.target_id, tab]));
    this.tabs.clear();
    const discovered = state.tabs.filter(tab => tab.target_id !== this.keepaliveTarget);
    // Keep undelivered deferred Opens in known-tab order and reserve their existing capacity slots
    // BEFORE newly discovered native/popup tabs are admitted, so failed inspection never evicts or reorders them.
    const discoveredIds = new Set(discovered.map(tab => tab.target_id));
    for (const [targetId, oldTab] of byTarget) {
      if (!discoveredIds.has(targetId) && browser.deferredOpenOptionsByTarget?.has(targetId)) {
        discovered.push(oldTab);
      }
    }
    // Preserve already-adopted identities before accepting native/popup tabs, in their existing order:
    // Chrome lists targets most recently active first, and a Tab strip must not reorder (MP-08/MP-10).
    const known = new Map([...byTarget.keys()].map((target, index) => [target, index]));
    discovered.sort((a, b) => (known.get(a.target_id) ?? known.size) - (known.get(b.target_id) ?? known.size));
    for (const tab of discovered) {
      if (this.tabs.size >= TAB_LIMIT) {
        const connection = await this.browser.ensureConnection();
        await connection.send("Target.closeTarget", { targetId: tab.target_id });
        continue;
      }
      const old = byTarget.get(tab.target_id);
      const id = old?.tab_id ?? `host-tab-${randomUUID()}`;
      const deferredBg = this.deferredRestoreTabs.get(id);
      const merged = { ...tab, tab_id: old?.tab_id ?? null, muted: Boolean(old?.muted), audible: Boolean(old?.audible) };
      if (deferredBg) {
        const hasRealTitle = typeof tab.title === "string" && tab.title.length > 0 && tab.title !== "about:blank" && tab.title !== tab.url;
        const committed = Boolean(tab.url && tab.url !== "about:blank" && (!deferredBg.blankDocId || (tab.document_id && tab.document_id !== deferredBg.blankDocId)));
        if (committed) {
          this.deferredRestoreTabs.delete(id);
          this.header.invalidate(id);
          if (!hasRealTitle && deferredBg.title) merged.title = deferredBg.title;
        } else {
          merged.url = deferredBg.url;
          merged.title = deferredBg.title || deferredBg.url;
        }
      } else {
        const pendingUrl = this.keychainPendingUrls?.get(tab.target_id);
        if (pendingUrl && (!merged.url || merged.url === "about:blank")) {
          merged.url = pendingUrl;
          if (merged.title === "about:blank") merged.title = "";
        } else if (pendingUrl && merged.url && merged.url !== "about:blank") {
          this.keychainPendingUrls.delete(tab.target_id);
        }
        if (old?.url && tab.url && old.url !== tab.url && this.savedFavicons?.has(id)) {
          try {
            if (new URL(old.url).origin !== new URL(tab.url).origin) this.savedFavicons.delete(id);
          } catch {
            this.savedFavicons.delete(id);
          }
        }
      }
      this.tabs.set(id, merged);
      // A page that committed while this read was under way is newer than what the read saw.
      this.commitsToRead?.delete(tab.target_id);
      const shown = browser.currentPageFrame?.(tab.target_id)?.frame;
      if (shown?.loaderId && tab.document_id && shown.loaderId !== tab.document_id) this.noteCommittedDocument(tab.target_id, shown.loaderId, shown.url);
    }
    const nativeAudio = typeof this.tabGroups?.audioStates === "function"
      ? await this.tabGroups.audioStates().catch(() => null)
      : null;
    if (nativeAudio && Array.isArray(nativeAudio.muted) && Array.isArray(nativeAudio.audible)) {
      const mutedSet = new Set(nativeAudio.muted);
      const audibleSet = new Set(nativeAudio.audible);
      for (const tab of this.tabs.values()) {
        tab.muted = mutedSet.has(tab.target_id);
        tab.audible = !tab.muted && audibleSet.has(tab.target_id);
      }
    } else {
      const nativeMuted = await this.tabGroups?.mutedTargets?.().catch(() => null);
      if (Array.isArray(nativeMuted)) {
        const mutedSet = new Set(nativeMuted);
        for (const tab of this.tabs.values()) tab.muted = mutedSet.has(tab.target_id);
      }
      const nativeAudible = await this.tabGroups?.audibleTargets?.().catch(() => null);
      if (Array.isArray(nativeAudible)) {
        const audibleSet = new Set(nativeAudible);
        for (const tab of this.tabs.values()) tab.audible = !tab.muted && audibleSet.has(tab.target_id);
      }
    }
    for (const [id, tab] of this.tabs) {
      tab.tab_id = id;
      if (!this.downloads.bindings.has(tab.target_id)) this.downloads.bind(tab,
        this.downloads.bindings.get(tab.opener_target_id)?.session ?? "browser-viewer");
    }
    for (const target of [...this.backgroundHolds.keys()]) if (![...this.tabs.values()].some(tab => tab.target_id === target)) void this.releaseBackground(target);
    for (const id of [...this.personInputAt.keys()]) if (!this.tabs.has(id)) this.personInputAt.delete(id);
    const tabIdByTarget = new Map([...this.tabs.values()].map(tab => [tab.target_id, tab.tab_id]));
    const openersWithLivePopup = new Set();
    for (const tab of this.tabs.values()) {
      const liveOpener = typeof tab.opener_target_id === "string" ? tabIdByTarget.get(tab.opener_target_id) : null;
      if (liveOpener && liveOpener !== tab.tab_id) openersWithLivePopup.add(liveOpener);
    }
    for (const [id, entry] of [...this.restoredOpeners]) {
      const tab = this.tabs.get(id);
      const savedOpenerId = typeof entry === "string" ? entry : entry?.openerTabId;
      if (!tab || (savedOpenerId && openersWithLivePopup.has(savedOpenerId))) this.restoredOpeners.delete(id);
    }
    for (const id of [...this.quarantinedRestoreUrls.keys()]) {
      const current = this.tabs.get(id);
      if (!current || current.url !== "about:blank") this.quarantinedRestoreUrls.delete(id);
    }
    for (const id of [...this.deferredRestoreTabs.keys()]) {
      if (!this.tabs.has(id)) this.deferredRestoreTabs.delete(id);
    }
    for (const id of [...(this.savedFavicons?.keys() ?? [])]) {
      if (!this.tabs.has(id)) this.savedFavicons.delete(id);
    }
    for (const id of [...this.pendingRestoreUrls.keys()]) {
      const current = this.tabs.get(id);
      if (!current || current.url !== "about:blank") this.pendingRestoreUrls.delete(id);
      else current.url = this.pendingRestoreUrls.get(id);
    }
    this.tabHistory?.prune(this.tabs.keys());
    this.formDrafts?.prune(this.tabs.keys());
    if (this.secretFilledDocs) {
      for (const id of [...this.secretFilledDocs.keys()]) {
        const liveTab = this.tabs.get(id);
        if (!liveTab || liveTab.document_id !== this.secretFilledDocs.get(id)) this.secretFilledDocs.delete(id);
      }
    }
    if (this.formDraftTimers) {
      for (const [id, timer] of [...this.formDraftTimers.entries()]) {
        if (!this.tabs.has(id)) { clearTimeout(timer); this.formDraftTimers.delete(id); }
      }
    }
    let formDraftsChanged = false;
    for (const tab of this.tabs.values()) {
      if (this.formDrafts?.noteLiveTab(tab.tab_id, tab.url, tab.document_id)) formDraftsChanged = true;
      if (!this.restoring && !this.quarantinedRestoreUrls?.has(tab.tab_id) && !this.webBotAuthRestoreUrls?.has(tab.tab_id) && !this.isDeferredUnloaded(tab.tab_id)) {
        const pending = this.formDrafts?.pendingFor(tab.tab_id);
        if (pending && normalizeDraftUrl(tab.url) === pending.url) {
          this.scheduleFormDraftRestore(tab.tab_id, this.generation);
        }
      }
    }
    if (formDraftsChanged && !this.restoring) void this.save().catch(() => {});
    // A surviving Tab keeps its committed page size; only retired Tabs drop theirs.
    for (const map of [this.layouts, this.layoutRevisions]) for (const id of [...map.keys()]) if (!this.tabs.has(id)) map.delete(id);
    // A Tab that opened in the resized window is laid out at the window's size, not the canonical one.
    // A Tab left at an older size by a resize that failed part-way is laid out again too.
    if (this.windowLayout) for (const tab of [...this.tabs.values()]) {
      if (this.isDeferredUnloaded(tab.tab_id)) continue;
      const l = this.layouts.get(tab.tab_id);
      if (l?.subscriptionId !== 'resize' || l.width !== this.windowLayout.width || l.height !== this.windowLayout.height) await this.setLayout(tab, 'resize', this.windowLayout);
    }
    const previous = this.activeTarget;
    const intent = this.pendingActive;
    const nativeActive = await this.tabGroups?.active?.().catch(() => null) ?? null;
    // A newer observation (Show tab, a navigation commit, a later reconcile) owns the active identity from here on.
    if (observation < this.observed) return this.tabState();
    // MP-08/MP-10: a Tab the page opened after the human input (window.open, target=_blank) is what Chromium now shows;
    // the opener's input selection must not pull the foreground back over it.
    const openedByInput = intent?.known && nativeActive && !intent.known.has(nativeActive) && [...this.tabs.values()].some(tab => tab.target_id === nativeActive);
    if (openedByInput && this.pendingActive === intent) { this.pendingActive = null; this.adoptedByInput.add(intent); }
    const restored = !openedByInput && !this.restoring && intent && [...this.tabs.values()].find(tab => tab.tab_id === intent.tab_id);
    if (restored) {
      if (this.pendingActive !== intent) return this.reconcile({ focusWindow });
      if (focusWindow || nativeActive !== restored.target_id) {
        await this.retireNativeForeground(restored.target_id);
        const connection = await this.browser.ensureConnection();
        if (this.pendingActive !== intent) return this.reconcile({ focusWindow });
        await this.tabGroups?.personSelection?.().catch(() => {});
        await connection.send('Target.activateTarget', {targetId:restored.target_id});
      }
      if (this.pendingActive !== intent) return this.reconcile({ focusWindow });
      this.pendingActive = null;
    } else if (intent && this.pendingActive === intent && !this.restoring && Date.now() >= intent.until) {
      // The saved selection cannot return (App uninstalled, Tab closed): the live native selection wins.
      this.pendingActive = null;
    }
    if (!restored && focusWindow) {
      const focusTarget = [...this.tabs.values()].find(tab => tab.target_id === nativeActive)?.target_id
        ?? this.tabs.values().next().value?.target_id;
      if (focusTarget) {
        const connection = await this.browser.ensureConnection();
        await connection.send('Target.activateTarget', { targetId: focusTarget }).catch(() => {});
      }
    }
    if (observation < this.observed) return this.tabState();
    const fallbackActive = previous && [...this.tabs.values()].some(tab => tab.target_id === previous) ? previous : null;
    this.activeTarget = restored?.target_id ?? nativeActive ?? fallbackActive;
    if (this.activeTarget !== previous) {
      await this.retireNativeForeground(this.activeTarget);
      this.holdWatchedBackground(previous);
    }
    const activeId = [...this.tabs.values()].find(tab => tab.target_id === this.activeTarget)?.tab_id ?? null;
    if (activeId && this.isDeferredUnloaded(activeId) && !this.restoring) {
      void this.resumeDeferredRestore(activeId).catch(() => {});
    }
    this.header.update([...this.tabs.values()], activeId, this.browser, this.tabGroups);
    const history = this.header.history(activeId);
    if (history) await withinMs(history, 10);
    const result = this.tabState();
    if (!this.restoring && !this.stopping) await this.save();
    return result;
  }
  /** Review #1016 P1: whether `tab` is Chrome's active Tab right now (live, not the last observation). */
  // `cached`: a key or wheel notch may use the owner snapshot until an activation/resize/detach event retires it (a miss reads live).
  async nativeFront(tab, { cached = false } = {}) {
    const active = (cached ? this.tabGroups?.cachedActive?.() : null) ?? await this.tabGroups?.active?.().catch(() => null);
    return !!active && active === tab.target_id;
  }
  // MP-08/MP-10/MP-11 (review #1016 P1): Chrome's own strip, wheel or shortcuts, or another actor,
  // can show another Tab in the one window. Whole-page native pixels and input of every other Tab
  // stop first (the claim is retired synchronously); `keep` is a Tab target known to be in front.
  retireNativeForeground(keep = null) {
    const kept = tabId => keep !== null && this.tabs.get(tabId)?.target_id === keep;
    if (this.foreground.tab && !kept(this.foreground.tab)) this.foreground.reset();
    return import('./kernel-browser-native.mjs').then(async ({ LinuxCapture }) => {
      for (const [id, entry] of [...this.compositors]) if (entry.source instanceof LinuxCapture && !kept(id)) await this.closeCompositors(id);
    });
  }
  computeInitialLayout(browser, targetId) {
    const tabbed = this.chromium.desktop ? (this.chromeWindows?.bound?.tabbed ?? null) : null;
    const cachedNative = tabbed?.page_rect?.width > 0 && tabbed?.page_rect?.height > 0 && tabbed?.scale > 0
      ? { target_id: targetId, width: Math.floor(tabbed.page_rect.width / tabbed.scale), height: Math.floor(tabbed.page_rect.height / tabbed.scale) }
      : null;
    let initialLayout = null;
    if (this.windowLayout && !this.restoring && (!this.chromium.desktop || cachedNative) && browser.canonical && !browser.applyCanonicalDisplay) {
      initialLayout = cachedNative
        ? { width: Math.min(this.windowLayout.width, 2 * Math.floor(cachedNative.width / 2)), height: Math.min(this.windowLayout.height, 2 * Math.floor(cachedNative.height / 2)) }
        : { width: this.windowLayout.width, height: this.windowLayout.height };
    }
    return { cachedNative, initialLayout };
  }
  async open(url, tabId = `host-tab-${randomUUID()}`, { signal, downloadSession, background = false, preholdFocus = null, deferSession = false, awaitNavigation = false, grantRequestedPlayback = false } = {}) {
    // A background Tab leaves the shown Tab, and the native claim on it, as they are.
    // Foreground open detaches any parked compositor asynchronously (tracked in displayTeardowns) so open() returns without stalling on teardown.
    if (!background) {
      void this.closeCompositors(undefined, { detachOnly: true });
      this.foreground.reset();
    }
    const created = await this.createTab(url, tabId, { signal, downloadSession, background, preholdFocus, deferSession, awaitNavigation, grantRequestedPlayback });
    const tab = this.tabs.get(tabId);
    const loadError = created?.load_error ?? null;
    // Only after an admitted foreground open succeeds, supersede stale pendingActive so open() can take the fast path.
    if (!background && tab && !this.restoring && this.pendingActive) {
      this.pendingActive = null;
    }
    const frame = tab && this.browser?.currentPageFrame?.(tab.target_id);
    const committedDoc = frame?.frame?.loaderId ?? (tab && this.browser?.committedPageDocument?.(tab.target_id)?.document_id);
    if (tab && (committedDoc || created?.deferredSession || created?.still_loading) && !this.pendingActive && !this.restoring && !this.webBotAuthRestoreUrls.has(tabId)) {
      if (committedDoc) tab.document_id = committedDoc;
      if (!background) {
        const previousTarget = this.activeTarget;
        if (previousTarget !== tab.target_id) {
          if (previousTarget) this.requestedPlaybackTargets.delete(previousTarget);
          await this.retireNativeForeground(tab.target_id);
        }
        this.activeTarget = tab.target_id;
        this.holdWatchedBackground(previousTarget);
      }
      const activeId = [...this.tabs.values()].find(t => t.target_id === this.activeTarget)?.tab_id ?? null;
      this.header?.update?.([...this.tabs.values()], activeId, this.browser, this.tabGroups);
      const state = this.tabState();
      if (!background && navigationUrl(url) === "about:blank") this.mirror?.v2?.prewarmOpen?.(tab);
      void this.save().catch(() => {});
      return { ...state, tab_id: tabId, ...(created?.deferredSession ? { deferredSession: true } : {}), ...(created?.still_loading ? { still_loading: true } : {}), ...(loadError ? { load_error: loadError } : {}) };
    }
    const state = await this.reconcile();
    return { ...state, tab_id: tabId, ...(loadError ? { load_error: loadError } : {}) };
  }
  async createTab(url, tabId, { signal, background = false, muted = false, downloadSession = "browser-viewer", deferredWebBotAuthRestoreUrl, deferredRestoreUrl, deferredRestoreTitle = "", deferredRestoreFavicon = null, quarantinedRestoreUrl, pendingRestoreUrl, webBotAuthProjectId, preholdFocus = null, deferSession = false, awaitNavigation = false, grantRequestedPlayback = false } = {}) {
    requireBrowserMemory();
    if (this.tabs.size >= TAB_LIMIT) await this.reconcile();
    if (this.tabs.size >= TAB_LIMIT) throw new Error("MD-2: host tab limit reached");
    const connection = await this.browser.ensureConnection();
    const browser = this.browser;
    assertNotCancelled(signal);
    const deferredRestore = typeof deferredWebBotAuthRestoreUrl === "string" ? navigationUrl(deferredWebBotAuthRestoreUrl) : null;
    const deferredBgRestore = typeof deferredRestoreUrl === "string" ? navigationUrl(deferredRestoreUrl) : null;
    const quarantinedRestore = typeof quarantinedRestoreUrl === "string" ? navigationUrl(quarantinedRestoreUrl) : null;
    const pendingRestore = typeof pendingRestoreUrl === "string" ? navigationUrl(pendingRestoreUrl) : null;
    const targetUrl = deferredRestore || deferredBgRestore ? "about:blank" : navigationUrl(url);
    const { targetId } = await connection.send("Target.createTarget", { url: "about:blank", ...(background ? { background: true } : {}) });
    if (browser !== this.browser) throw new BrowserActionError('browser_unavailable', 'MP-08: browser restarted; interrupted action was not replayed');
    const deferredDocId = deferredBgRestore ? `deferred:${targetId}` : "";
    this.tabs.set(tabId, {
      tab_id: tabId,
      target_id: targetId,
      url: deferredBgRestore ?? pendingRestore ?? url,
      title: deferredBgRestore ? (deferredRestoreTitle || deferredBgRestore) : "",
      document_id: deferredDocId,
      muted: Boolean(muted),
      audible: false,
    });
    if (grantRequestedPlayback && !this.restoring && !muted && targetUrl !== "about:blank") {
      this.armRequestedPlayback(targetId);
    }
    if (muted) await this.tabGroups?.setMuted?.(targetId, true).catch(() => {});
    this.tabHistory.noteTabCreated(tabId, quarantinedRestore ?? deferredBgRestore ?? pendingRestore ?? targetUrl);
    if (deferredRestore) this.webBotAuthRestoreUrls.set(tabId, { url: deferredRestore, projectId: webBotAuthProjectId });
    if (deferredBgRestore) {
      browser.documentIdsByTarget?.set?.(targetId, deferredDocId);
      this.deferredRestoreTabs.set(tabId, {
        url: deferredBgRestore,
        title: deferredRestoreTitle,
        favicon_png_base64: validFaviconPngBase64(deferredRestoreFavicon),
        blankDocId: deferredDocId,
      });
    }
    this.downloads.bind(this.tabs.get(tabId), downloadSession);
    if (background && !deferredRestore && !this.restoring) this.noteTabUnwatched(tabId);
    this.observed = ++this.observations;
    // Row 2372: unloaded deferred background tabs stay completely unattached until opened or requested.
    if (deferredBgRestore) return;
    try {
      // The page session is configured (no scrollbar gutter, window layout, signed first request) before the first
      // document loads: a setting that arrives after the first layout leaves that document as it was.
      const { cachedNative, initialLayout } = this.computeInitialLayout(browser, targetId);
      const nativeVp = !initialLayout && this.windowLayout && !this.restoring && this.chromium.desktop
        ? (cachedNative ? Promise.resolve(cachedNative) : Promise.resolve(browser.nativeViewport?.(targetId)).catch(() => null))
        : null;
      const needsDeferredLayout = Boolean(!initialLayout && this.windowLayout && !this.restoring);
      const canPipelineNavigate = typeof browser.configurePageTargetSession === "function" && targetUrl !== "about:blank" && !deferredRestore && !needsDeferredLayout && browser.webBotAuth?.byTab.has(tabId) !== true;
      const sessionPromise = browser.ensureTargetSession(connection, targetId, {
        seedFrame: !this.restoring,
        initialLayout,
        runObserverImmediately: targetUrl === "about:blank",
        ...(canPipelineNavigate ? { navigateUrl: targetUrl, awaitNavigation } : {}),
        ...(preholdFocus ? { preholdFocus } : {}),
      });
      // For viewer foreground opens to a remote URL, overlap Target.attachToTarget + cold-renderer
      // setup + Page.navigate with the viewer's open-reply/mirror_subscribe round trip. Every
      // subsequent operation on this target joins the same targetSessionAttempts promise.
      if (deferSession && !background && !this.restoring && canPipelineNavigate) {
        if (initialLayout) {
          const before = this.pageSize(tabId);
          this.layouts.set(tabId, { ...initialLayout, subscriptionId: 'resize' });
          this.noteLayout(tabId, before);
        }
        sessionPromise.then(() => {
          const current = this.tabs.get(tabId);
          const doc = browser.documentIdsByTarget?.get(targetId);
          if (current && current.target_id === targetId && !current.document_id && typeof doc === "string" && doc) {
            current.document_id = doc;
          }
        }, () => {
          // If Chromium was explicitly stopped or already replaced, only drop this controller's unsent setup.
          if (browser !== this.browser || browser.closed) {
            browser.deferredOpenOptionsByTarget?.delete(targetId);
            return;
          }
          // If the inherited CDP pipe closed or Chromium exited, keep the returned tab and its URL
          // in this.tabs / tabs.json so the production browser recovery lifecycle (startNow) restores
          // the same tab_id at its destination URL on generation + 1 and refuses stale-generation binds.
          if (!this.isBrowserLive(browser) || !browser.connection?.isOpen?.()) {
            return;
          }
          // Live pipe with a session-only detach (e.g. Target.detachedFromTarget during attach):
          // verify target liveness via Target.getTargetInfo before retiring the returned tab ID.
          const liveConn = browser.connection;
          void liveConn.send("Target.getTargetInfo", { targetId }).then(() => {}, infoErr => {
            if (browser === this.browser && !browser.closed && this.isBrowserLive(browser) && /no target|target.*not found/i.test(infoErr?.message ?? "")) {
              browser.deferredOpenOptionsByTarget?.delete(targetId);
              const current = this.tabs.get(tabId);
              if (current && current.target_id === targetId) this.tabs.delete(tabId);
            }
          });
        });
        return { deferredSession: true };
      }
      const sessionId = await sessionPromise;
      let layoutDone = null;
      if (initialLayout && browser.viewportByTarget?.has?.(targetId)) {
        const before = this.pageSize(tabId);
        this.layouts.set(tabId, { ...initialLayout, subscriptionId: 'resize' });
        this.noteLayout(tabId, before);
      } else if (this.windowLayout && !this.restoring) {
        layoutDone = this.setLayout(this.tabs.get(tabId), 'resize', this.windowLayout, nativeVp).catch(() => {});
      }
      // Open answers once the Tab exists for human viewers; for agent opens (Row 1462),
      // await Page.navigate and report DNS/connection/HTTP load errors so no agent reports an unreachable page as open.
      let openNavOutcome = canPipelineNavigate && awaitNavigation
        ? (browser.consumeOpenNavigationOutcome?.(targetId) ?? null)
        : null;
      // A page whose server has not answered yet does not answer for its frames either.
      const frameDone = !openNavOutcome?.still_loading && !this.restoring && !browser.currentPageFrame?.(targetId) && !browser.committedPageDocument?.(targetId) && browser.seedPageFrame
        ? connection.send("Page.getFrameTree", {}, sessionId).then(tree => { if (tree?.frameTree?.frame?.loaderId) browser.seedPageFrame(targetId, connection, sessionId, tree.frameTree.frame, tree.frameTree); }, () => {})
        : null;
      if (layoutDone || frameDone) await Promise.all([layoutDone, frameDone]);
      if (browser.webBotAuth?.byTab.has(tabId) === true) await browser.attachWebBotAuth(tabId, targetId, sessionId);
      if (targetUrl !== "about:blank" && !canPipelineNavigate) {
        if (awaitNavigation) {
          try {
            const navResult = await connection.send("Page.navigate", { url: targetUrl }, sessionId);
            const loadError = navResult?.isDownload === true
              ? null
              : (typeof browser.inspectNavigationLoadError === "function"
                ? browser.inspectNavigationLoadError(targetId, targetUrl, navResult)
                : classifyNavigationLoadError({ errorText: navResult?.errorText, url: targetUrl }));
            openNavOutcome = {
              loader_id: arrivingLoaderId(navResult),
              load_error: loadError,
            };
          } catch (navError) {
            if (navigationStillLoading(navError)) {
              const classified = await this.classifyKeychainWaiting(navError, this.isBrowserLive(browser), { targetId, requireCookieBlock: true });
              if (classified?.code === "browser_macos_keychain_waiting") throw classified;
              openNavOutcome = { loader_id: null, still_loading: true };
            } else {
              openNavOutcome = {
                loader_id: null,
                load_error: classifyNavigationLoadError({ errorText: navError?.message || "navigation_failed", url: targetUrl }),
              };
            }
          }
        } else {
          connection.send("Page.navigate", { url: targetUrl }, sessionId).catch(() => {});
        }
      }
      if (openNavOutcome?.loader_id) {
        const currentTab = this.tabs.get(tabId);
        if (currentTab && currentTab.target_id === targetId) currentTab.document_id = openNavOutcome.loader_id;
      }
      // Row 2701: Chrome's answer to Page.navigate can come before its word that this page (or its error page) is shown.
      if (openNavOutcome?.loader_id) await this.documentShown(targetId, openNavOutcome.loader_id, signal);
      if (openNavOutcome?.load_error) return { load_error: openNavOutcome.load_error };
      if (openNavOutcome?.still_loading) {
        if (awaitNavigation) {
          const classified = await this.classifyKeychainWaiting(
            openNavOutcome.still_loading_error ?? Object.assign(new Error("Page.navigate timed out"), { code: "browser_cdp_timeout" }),
            this.isBrowserLive(browser),
            { targetId, requireCookieBlock: true },
          );
          if (classified?.code === "browser_macos_keychain_waiting") throw classified;
        }
        return { still_loading: true };
      }
    } catch (error) {
      this.requestedPlaybackTargets.delete(targetId);
      this.tabs.delete(tabId);
      if (browser.closePageTarget) {
        const closing = browser.closePageTarget(connection, targetId).catch(() => {});
        if (error?.code !== "browser_macos_keychain_waiting") await closing;
      }
      throw error;
    }
  }
  armRequestedPlayback(targetId, { previousDocumentId = null } = {}) {
    if (!targetId || !this.browser) return;
    this.requestedPlaybackTargets.set(targetId, {
      browser: this.browser,
      previousDocumentId,
      documentId: null,
      appliedCount: 0,
      expiresAt: Date.now() + REQUESTED_PLAYBACK_GRANT_TTL_MS,
    });
  }
  async applyRequestedPlayback(targetId, documentId, sessionId = null) {
    const browser = this.browser;
    if (!browser) return;
    const isEligible = () => {
      const tab = [...this.tabs.values()].find(t => t.target_id === targetId);
      return Boolean(tab && !tab.muted && !this.backgroundHolds.has(targetId));
    };
    if (!isEligible()) return;
    let connection = browser.connection;
    let resolvedSessionId = sessionId;
    if (!connection?.isOpen?.() || !resolvedSessionId) {
      const resolved = await browser.resolvePageTarget(targetId).catch(() => null);
      if (!resolved || this.browser !== browser || !isEligible()) return;
      connection = resolved.connection;
      resolvedSessionId = resolved.sessionId;
    }
    const currentDoc = browser.documentIdsByTarget?.get(targetId);
    if (documentId && currentDoc && currentDoc !== documentId) return;
    await withinMs(
      connection.send(
        "Runtime.evaluate",
        { expression: GRANT_REQUESTED_PLAYBACK_EXPRESSION, userGesture: true, returnByValue: true },
        resolvedSessionId,
      ).catch(() => null),
      1000,
    );
  }
  // Until the browser has heard of the commit, every input that names the new page is refused.
  async documentShown(targetId, documentId, signal) {
    const browser = this.browser, deadline = Date.now() + OPEN_COMMIT_WAIT_MS;
    if (typeof browser?.whenDocumentMoves !== "function") return;
    while (browser === this.browser && !signal?.aborted) {
      const now = browser.documentIdsByTarget.get(targetId), left = deadline - Date.now();
      if (now === documentId || left <= 0) return;
      const moved = browser.whenDocumentMoves(targetId, now);
      try { await withinMs(moved.promise, left); } finally { moved.cancel(); }
    }
  }
  // Row 2701: the stored Tab names the page Chrome shows from its commit on, for every reader, not only after the next state
  // read. The record is replaced, as reconcile does, never changed: a request already under way keeps the page it was checked
  // against and is refused on the new one. Title and saving still come from the next read (`commitsToRead`).
  noteCommittedDocument(targetId, documentId, url) {
    if (url && url !== "about:blank") this.clearKeychainNavWaiting(targetId);
    for (const [id, tab] of this.tabs) {
      if (tab.target_id !== targetId) continue;
      if (tab.document_id === documentId) return;
      dropAsyncWheels(this.browser, targetId);
      // An empty page keeps the address the Tab is waiting to open or to restore.
      this.tabs.set(id, { ...tab, document_id: documentId, ...(url && url !== "about:blank" ? { url } : {}) });
      this.commitsToRead.add(targetId);
      return;
    }
  }
  handleRequestedPlaybackCommit(targetId, documentId, sessionId, url) {
    const grant = this.requestedPlaybackTargets.get(targetId);
    if (!grant) return;
    if (grant.browser !== this.browser || Date.now() > grant.expiresAt) {
      this.requestedPlaybackTargets.delete(targetId);
      return;
    }
    if (grant.documentId === null) {
      if (url === "about:blank" || (grant.previousDocumentId && documentId === grant.previousDocumentId)) return;
      grant.documentId = documentId;
      grant.appliedCount += 1;
      void this.applyRequestedPlayback(targetId, documentId, sessionId);
      return;
    }
    if (documentId && documentId !== grant.documentId) {
      this.requestedPlaybackTargets.delete(targetId);
    }
  }
  handleRequestedPlaybackLoad(targetId, documentId, sessionId) {
    const grant = this.requestedPlaybackTargets.get(targetId);
    if (!grant) return;
    if (grant.browser !== this.browser || Date.now() > grant.expiresAt) {
      this.requestedPlaybackTargets.delete(targetId);
      return;
    }
    if (grant.documentId === null) {
      const frameUrl = this.browser?.currentPageFrame?.(targetId)?.frame?.url ?? "";
      if (!documentId || frameUrl === "about:blank" || (grant.previousDocumentId && documentId === grant.previousDocumentId)) return;
      grant.documentId = documentId;
    } else if (documentId && documentId !== grant.documentId) {
      this.requestedPlaybackTargets.delete(targetId);
      return;
    }
    const targetDoc = grant.documentId;
    this.requestedPlaybackTargets.delete(targetId);
    void this.applyRequestedPlayback(targetId, targetDoc, sessionId);
  }
  async settleRequestedPlayback(targetId, documentId = null, { failed = false } = {}) {
    const grant = this.requestedPlaybackTargets.get(targetId);
    if (!grant) return;
    if (failed || grant.browser !== this.browser || Date.now() > grant.expiresAt) {
      this.requestedPlaybackTargets.delete(targetId);
      return;
    }
    // The answer to an open or navigate can come before the asked page has committed: the Tab still shows the empty or the
    // older page. The permission is not spent on that one; the commit, or at the latest the load, of the asked page takes it.
    const shown = this.browser.currentPageFrame?.(targetId)?.frame;
    if (!shown || shown.loaderId !== documentId || shown.url === "about:blank") return;
    if (grant.appliedCount === 0 && documentId) {
      grant.documentId = documentId;
      grant.appliedCount += 1;
      await this.applyRequestedPlayback(targetId, documentId);
    }
  }
  async resumeWebBotAuthRestore(tabId, { allowUnsigned = false } = {}) {
    const deferred = this.webBotAuthRestoreUrls.get(tabId);
    if (!deferred) return;
    if (!allowUnsigned && !this.browser?.webBotAuth?.byTab?.has(tabId)) return;
    const tab = this.tabs.get(tabId);
    if (!tab) {
      this.webBotAuthRestoreUrls.delete(tabId);
      this.webBotAuthProjects.delete(tabId);
      return;
    }
    const connection = await this.browser.ensureConnection();
    const sessionId = await this.browser.ensureTargetSession(connection, tab.target_id);
    this.tabHistory.noteTabCreated(tabId, deferred.url);
    await sendNavigation(connection, deferred.url, sessionId);
    this.webBotAuthRestoreUrls.delete(tabId);
    tab.url = deferred.url;
    this.stateSignal.notify();
  }
  isDeferredUnloaded(tabId) {
    const entry = this.deferredRestoreTabs?.get(tabId);
    return Boolean(entry && !entry.navigated);
  }
  isUncommittedDeferredBlank(tab) {
    const tabId = typeof tab === "string" ? tab : tab?.tab_id;
    if (!tabId) return false;
    const deferred = this.deferredRestoreTabs?.get(tabId);
    if (!deferred || deferred.url === "about:blank") return false;
    const liveTab = typeof tab === "object" && tab?.target_id ? tab : this.tabs.get(tabId);
    if (!liveTab) return false;
    const frameEntry = this.browser?.pageFramesByTarget?.get?.(liveTab.target_id)
      ?? this.browser?.suspendedPageFrames?.get?.(liveTab.target_id);
    const frameUrl = frameEntry?.frame?.url;
    if (typeof frameUrl === "string" && frameUrl && frameUrl !== "about:blank") return false;
    const liveDoc = this.browser?.documentIdsByTarget?.get?.(liveTab.target_id) ?? liveTab.document_id;
    if (deferred.blankDocId && liveDoc && liveDoc !== deferred.blankDocId) return false;
    return true;
  }
  async waitForDeferredCommit(tabId, signal, timeoutMs = this.deferredCommitWaitMs) {
    assertNotCancelled(signal);
    const live = this.tabs.get(tabId);
    if (!live || !this.browser) return;
    const deferred = this.deferredRestoreTabs?.get(tabId);
    const blankDoc = deferred?.blankDocId;
    const currentDoc = this.browser.documentIdsByTarget?.get(live.target_id) ?? live.document_id;
    const waitMs = Number.isFinite(timeoutMs) && timeoutMs > 0 ? timeoutMs : 5_000;
    if (deferred && blankDoc && currentDoc === blankDoc && typeof this.browser.whenDocumentMoves === "function") {
      const watch = this.browser.whenDocumentMoves(live.target_id, blankDoc);
      let onAbort;
      const aborted = signal
        ? new Promise((_, reject) => {
            onAbort = () => reject(Object.assign(new Error("MD-3: browser action cancelled"), { code: "browser_action_cancelled" }));
            if (signal.aborted) onAbort();
            else signal.addEventListener("abort", onAbort, { once: true });
          })
        : null;
      try {
        await (aborted ? Promise.race([withinMs(watch.promise, waitMs), aborted]) : withinMs(watch.promise, waitMs));
      } finally {
        watch.cancel();
        if (onAbort) signal?.removeEventListener("abort", onAbort);
      }
      assertNotCancelled(signal);
    }
    const updated = this.tabs.get(tabId) ?? live;
    const liveDoc = this.browser.documentIdsByTarget?.get(updated.target_id) ?? updated.document_id;
    if (deferred && blankDoc && liveDoc === blankDoc && this.deferredRestoreTabs?.has(tabId)) {
      throw new BrowserActionError("browser_cdp_timeout", "deferred restored tab is still loading");
    }
    if (typeof liveDoc === "string" && liveDoc) updated.document_id = liveDoc;
  }
  async resumeDeferredRestore(tabId, { waitForCommit = false, historyKey = false, signal } = {}) {
    if (!this.deferredRestoreTabs?.size && !this.resumingRestoreTabs?.size) return false;
    const pending = this.resumingRestoreTabs?.get(tabId);
    if (pending) {
      const result = await pending;
      if (waitForCommit && result?.resumed && !result.committed) await this.waitForDeferredCommit(tabId, signal);
      return Boolean(result?.resumed);
    }
    const deferred = this.deferredRestoreTabs?.get(tabId);
    if (!deferred || deferred.navigated) {
      if (deferred?.navigated && waitForCommit) await this.waitForDeferredCommit(tabId, signal);
      return false;
    }
    const run = (async () => {
      const tab = this.tabs.get(tabId);
      if (!tab || !this.browser) {
        this.deferredRestoreTabs.delete(tabId);
        return { resumed: false, committed: false };
      }
      await this.wakeTarget(tab.target_id);
      const connection = await this.browser.ensureConnection();
      const sessionId = await this.browser.ensureTargetSession(connection, tab.target_id, {
        seedFrame: true,
        runObserverImmediately: false,
      });
      const seededDoc = this.browser.documentIdsByTarget?.get(tab.target_id);
      if (typeof seededDoc === "string" && seededDoc) {
        deferred.blankDocId = seededDoc;
        tab.document_id = seededDoc;
      } else {
        deferred.blankDocId ??= tab.document_id ?? null;
      }
      if (this.windowLayout) {
        const l = this.layouts.get(tabId);
        if (l?.subscriptionId !== 'resize' || l.width !== this.windowLayout.width || l.height !== this.windowLayout.height) {
          await this.setLayout(tab, 'resize', this.windowLayout).catch(() => {});
        }
      }
      this.tabHistory.noteTabCreated(tabId, deferred.url);
      let committed = false;
      if (historyKey) {
        // Page.navigate can reply before the new renderer can read history.
        // Wait for Page.frameNavigated instead of treating its loader id as a commit.
        try {
          await connection.send("Page.navigate", { url: deferred.url }, sessionId, { timeoutMs: INPUT_DOCUMENT_WAIT_MS });
          await this.waitForDeferredCommit(tabId, signal);
          committed = true;
        } catch (error) {
          if (error.code !== "browser_cdp_timeout") throw error;
          // A silent page must not compete with Back for the next navigation.
          assertNotCancelled(signal);
          await connection.send("Page.stopLoading", {}, sessionId);
        }
      } else if (waitForCommit && typeof this.browser.navigate === "function") {
        const initialDoc = tab.document_id ?? this.browser.documentIdsByTarget?.get(tab.target_id) ?? "";
        const navigated = await this.browser.navigate({ target_id: tab.target_id, document_id: initialDoc, url: deferred.url, anyDocument: true }, { signal })
          .catch(error => { if (navigationStillLoading(error)) return { still_loading: true }; throw error; });
        committed = navigated?.still_loading !== true;
        const committedDoc = (typeof navigated?.document_id === "string" && navigated.document_id)
          ? navigated.document_id
          : this.browser.documentIdsByTarget?.get(tab.target_id);
        const live = this.tabs.get(tabId) ?? tab;
        if (typeof committedDoc === "string" && committedDoc) live.document_id = committedDoc;
      } else {
        await sendNavigation(connection, deferred.url, sessionId);
        const committedDoc = this.browser.documentIdsByTarget?.get(tab.target_id);
        const live = this.tabs.get(tabId) ?? tab;
        if (typeof committedDoc === "string" && committedDoc) live.document_id = committedDoc;
      }
      // Keep the saved URL/title/icon in deferredRestoreTabs until Chrome commits a non-about:blank URL so a slow load or
      // crash mid-load can never overwrite tabs.json with about:blank; reconcile() deletes the entry once committed.
      if (committed) {
        this.deferredRestoreTabs.delete(tabId);
        this.header.invalidate(tabId);
      } else {
        deferred.navigated = true;
      }
      const live = this.tabs.get(tabId) ?? tab;
      live.url = deferred.url;
      if (this.formDrafts?.pendingFor(tabId)) this.scheduleFormDraftRestore(tabId, this.generation);
      this.stateSignal.notify();
      return { resumed: true, committed };
    })().finally(() => { this.resumingRestoreTabs?.delete(tabId); });
    this.resumingRestoreTabs?.set(tabId, run);
    const result = await run;
    if (waitForCommit && !historyKey && result.resumed && !result.committed) {
      throw new BrowserActionError("browser_cdp_timeout", "deferred restored tab is still loading");
    }
    return result.resumed;
  }
  async resumeQuarantinedRestore(tabId) {
    const url = this.quarantinedRestoreUrls.get(tabId);
    if (!url) return { still_loading: false };
    const tab = this.tabs.get(tabId);
    if (!tab) {
      this.quarantinedRestoreUrls.delete(tabId);
      return { still_loading: false };
    }
    const connection = await this.browser.ensureConnection();
    const sessionId = await this.browser.ensureTargetSession(connection, tab.target_id);
    this.tabHistory.noteTabCreated(tabId, url);
    const sent = await sendNavigation(connection, url, sessionId);
    this.quarantinedRestoreUrls.delete(tabId);
    tab.url = url;
    await this.save().catch(() => {});
    this.stateSignal.notify();
    return sent;
  }
  async target(command) {
    const started = timestamp();
    if (command.generation !== this.generation) throw new UserDomainRefusal("stale_epoch");
    await this.reconcile();
    this.timing('target_reconcile', started);
    const tab = this.tabs.get(command.tab_id);
    if (!tab) throw new UserDomainRefusal("stale_reference", "display_retired");
    return tab;
  }
  /** The Tab this host already owns under that generation: activating it needs no read of the other Tabs' renderers. */
  ownedTab(command) {
    if (command.generation !== this.generation) throw new UserDomainRefusal("stale_epoch");
    const tab = this.tabs.get(command.tab_id);
    if (!tab) throw new UserDomainRefusal("stale_reference", "display_retired");
    return tab;
  }
  async mirrorTarget(command) {
    if (command.generation !== this.generation) throw new UserDomainRefusal("stale_epoch");
    const stored = this.tabs.get(command.tab_id);
    if (!stored) throw new UserDomainRefusal("stale_reference", "display_retired");
    const current = this.browser.currentPageFrame?.(stored.target_id);
    if (current) {
      const copy = { ...stored };
      const frameLoaderId = current.frame.loaderId;
      const frameUrl = typeof current.frame.url === "string" && current.frame.url ? current.frame.url : "";
      const sameDocument = !frameLoaderId || frameLoaderId === stored.document_id;
      if (frameLoaderId) copy.document_id = frameLoaderId;
      if (frameUrl && (!sameDocument || !copy.url)) copy.url = frameUrl;
      return copy;
    }
    const resolved = await this.displayTarget(command);
    const pending = this.browser.pendingNavigationByTarget?.get(stored.target_id);
    if (pending?.document_id === resolved.document_id && typeof pending.url === "string" && pending.url && (!resolved.url || resolved.url === stored.url)) {
      return { ...resolved, url: pending.url };
    }
    return resolved;
  }
  /** The Tab with the page it shows now: a page that commits during the read is read again, not refused. */
  async openingTarget(command) {
    for (let attempt = 0; ; attempt++) {
      try { return await this.displayTarget(command); }
      catch (error) { if (error?.code !== "user_domain_stale_reference" || attempt === 2 || !this.tabs.has(command.tab_id)) throw error; }
    }
  }
  displayTarget(command, native = false, wait = 0) { return resolveDisplayTarget(this, command, native, wait); }

  sampleLane(tab) {
    let lane=this.sampleLanes.get(tab.tab_id);
    if(!lane){lane=new SampleLane();this.sampleLanes.set(tab.tab_id,lane)}
    return lane;
  }
  // MP-08/MP-11: all display routes consume already-masked PNGs. Use the full
  // viewport so protected DOM bounds cannot shift with a page/crop origin.
  async displayScreenshot(tab,clip=null,optimizeForSpeed=true){
    return captureProtectedDisplay(this,tab,clip,optimizeForSpeed);
  }
  screenshot(tab, clip = null, protectedCapture = false, format = "png", optimizeForSpeed = true, mask = true) {
    return capturePageScreenshot(this, tab, clip, protectedCapture, format, optimizeForSpeed, mask);
  }
  armDisplayExpiry(stream) {
    clearTimeout(stream.timer);
    stream.timer = setTimeout(() => {
      if (this.displays.get(stream.subscription_id) !== stream) return;
      // A renewed lease moves `expires` without a credit that would arm this timer again.
      if (stream.expires > Date.now()) return this.armDisplayExpiry(stream);
      void this.removeDisplay(stream).then(() => { this.releaseViewerBackgroundHold(stream.tab_id); this.noteTabUnwatched(stream.tab_id); }, () => {});
    }, Math.max(1, stream.expires - Date.now()));
    stream.timer.unref?.();
  }
  async removeDisplay(reference) {
    const stream=typeof reference==='string'?this.displays.get(reference):reference;
    if(!stream||this.displays.get(stream.subscription_id)!==stream)return;
    clearTimeout(stream.timer);
    if(stream.source_kind==='desktop')return this.desktopDisplay.remove(stream);
    this.displays.delete(stream.subscription_id);
    this.cpuGovernor?.unregister(stream.subscription_id);
    const last=![...this.displays.values()].some(s=>s.tab_id===stream.tab_id);
    // Detachment ends delivery immediately; the host owns reaping until stop.
    // The Tab's compositor serves only its displays: its captures stop alongside the stream's slower close, never behind it.
    const closing=Promise.allSettled([last?this.closeCompositors(stream.tab_id):undefined,last?this.closeRegionScreencasts(stream.tab_id):undefined,stream.close()]).then(results=>{
      for(const result of results)if(result.status==='rejected'){
        this.displayTeardownErrors.push(result.reason);this.timing('display_teardown_failed',timestamp());
      }
    }).finally(()=>this.displayTeardowns.delete(closing));
    this.displayTeardowns.add(closing);
    if(last){
      await this.releaseWatchedWindow(stream.tab_id);
      await this.releaseTabScale(stream.tab_id);
    }
  }
  async displayResumeBinding(stream,signal) {
    assertNotCancelled(signal);
    if(stream.source_kind==='region'){
      const source=stream.regionSource;
      if(!source||typeof stream.regionCurrent!=='function'||!await stream.regionCurrent()||!stream.regionLease?.isAlive()||!stream.regionWindow?.isCurrent()||!source.valid()||source.closed||source.allowed&&!source.allowed(this.protection))throw new UserDomainRefusal('stale_reference','display_retired');
      assertNotCancelled(signal);
      return source;
    }
    if(stream.source_kind==='desktop'){
      const binding=this.chromium.desktop?.binding();
      if(!binding||binding.surface_id!==stream.tab_id||binding.generation!==stream.desktop_generation)throw new UserDomainRefusal('stale_reference','display_retired');
      return binding;
    }
    const tab=await this.displayTarget({tab_id:stream.tab_id,generation:this.generation});
    assertNotCancelled(signal);
    if(tab.document_id!==stream.document_id)throw new UserDomainRefusal('stale_reference','display_retired');
    const viewport=this.viewport();
    const source=this.compositors.get(tab.tab_id)?.source;
    if(source?.closed||source?.allowed&&!source.allowed(this.protection))throw new UserDomainRefusal('stale_reference','display_retired');
    const key=JSON.stringify([tab.target_id,tab.document_id,viewport.width,viewport.height,viewport.device_scale_factor,source?.regionRevision]);
    if(stream.resumeSourceIdentity?.key!==key||stream.resumeSourceIdentity?.source!==source)stream.resumeSourceIdentity={key,source};
    return stream.resumeSourceIdentity;
  }
  // Protocol 552: input this observer has parked behind a busy renderer; the viewer holds its preview handover until it is admitted.
  parkedState(scope) {
    const state = this.observe(this.tabState(), null, scope), parked_input = this.busyInputs.parked(scope);
    return parked_input ? { ...state, parked_input } : state;
  }
  observe(result, tab, scope) {
    let observed = this.observedDocuments.get(scope);
    if (!observed) {
      if (this.observedDocuments.size >= 64) this.observedDocuments.delete(this.observedDocuments.keys().next().value);
      observed = new Map(); this.observedDocuments.set(scope, observed);
    }
    const tabs = tab ? [tab] : [...this.tabs.values()];
    for (const current of tabs) observed.set(current.tab_id, current.document_id);
    for (const id of observed.keys()) if (!this.tabs.has(id)) observed.delete(id);
    return result;
  }
  // Row 1768: Chrome answers nothing about a page once it loads another document in its place. The frame record of the
  // navigation that takes the document this page copy's input was aimed at, or undefined.
  leavingFrame(command) {
    if (command.input?.kind !== 'mirror' || typeof command.document_id !== 'string') return undefined;
    const browser = this.browser, target = this.tabs.get(command.tab_id)?.target_id, frame = browser?.suspendedPageFrames?.get(target);
    if (frame?.frame?.loaderId !== command.document_id || browser.pageFramesByTarget.has(target)) return undefined;
    // A closed connection, or another session of the tab, says nothing about the page: the input's own checks report it.
    if (frame.connection !== browser.connection || frame.connection?.isOpen?.() !== true || frame.sessionId !== browser.sessionsByTarget.get(target)) return undefined;
    // It answered since that navigation began: the load came to nothing. If the page is busy later, its input is parked as before.
    return this.leavingProbes.get(frame)?.answered ? undefined : frame;
  }
  // One question per navigation, asked beside the inputs and never waited for longer than LEAVING_PROBE_MS: unanswered, the page
  // is being left. An answer means that the load came to nothing, and the page takes input again.
  async leaving(command) {
    const frame = this.leavingFrame(command);
    if (!frame) return false;
    let probe = this.leavingProbes.get(frame);
    if (!probe) {
      probe = { until: performance.now() + LEAVING_PROBE_MS, answered: false };
      probe.done = frame.connection.send('Runtime.evaluate', { expression: '0' }, frame.sessionId, { timeoutMs: null }).then(() => { probe.answered = true; this.busyInputs.wake(); }, () => { this.leavingProbes.delete(frame); });
      this.leavingProbes.set(frame, probe);
    }
    const left = probe.until - performance.now();
    if (!probe.answered && left > 0) { let timer; await Promise.race([probe.done, new Promise(resolve => { timer = setTimeout(resolve, left); })]); clearTimeout(timer); }
    return this.leavingFrame(command) === frame;
  }
  // The surface a person's input acts on: Chrome's own band (no page renderer behind its fences) or the page.
  inputLane(command) {
    const stream = typeof command.binding_id === 'string' ? [...this.displays.values()].find(s => s.binding_id === command.binding_id) : null;
    if (['browser_chrome', 'browser_auxiliary'].includes(stream?.regionTarget?.kind)) return 'band';
    // A wheel parked behind a busy renderer is not what a key waits for: it scrolls, the key types where focus already is.
    // One Tab's page never holds back the input of another Tab.
    const kind = command.input?.kind === 'mirror' ? command.input.action?.kind : command.input?.kind;
    return `${kind === 'scroll' || kind === 'scroll_to' ? 'wheel' : 'page'}${typeof command.tab_id === 'string' ? `\0${command.tab_id}` : ''}`;
  }
  // A person's input queues in order while a busy renderer cannot answer the fences; agents keep awaiting their ack.
  async request(command, options) {
    const person = !command._agent_input && !command.focused_agent;
    // B3e: an agent acting in the Tab keeps the pointer; a hover then changes nothing the agent sees.
    if (person && hoverMove(command) && this.agentBusy.has(command.tab_id)) return this.tabState();
    if (person) this.notePersonInput(command);
    const acting = !person && typeof command.tab_id === 'string' && ['input', 'navigate', 'snapshot', 'screenshot', 'save', 'wait', 'resize'].includes(command.op) ? command.tab_id : null;
    if (acting) this.noteAgentBusy(acting, 1);
    try {
      // Rows 1667 & 1768: clicks, keys, typing, focus and wheel that resolve from cached geometry go live via Input.*.
      // Cache misses, right-clicks, cross-origin iframes, scroll_to, set and selection park in busyInputs without blocking the host barrier.
      if (command.op === 'input' && person && !this.mirror?.canResolveLeaving?.(command) && await this.leaving(command)) {
        this.timing('busy_input_page_leaving', timestamp());
        return this.busyInputs.hold(command.observed_by ?? "adapter", command, options);
      }
      return await (command.op === "input" && person
        ? this.busyInputs.submit(command.observed_by ?? "adapter", command, options) : this.requestNow(command, options));
    } finally {
      if (acting) {
        setTimeout(() => this.noteAgentBusy(acting, -1), SPINNER_LINGER_MS).unref?.();
        // Reconcile the background lease after navigation or capture changes its session.
        const target = this.tabs.get(acting)?.target_id;
        if (target !== undefined) void this.assertBackground(target).catch(() => {});
      }
    }
  }
  // The person's typing, click or scroll in a Tab (not a hover) keeps that Tab theirs until they have been idle for PERSON_IDLE_MS.
  notePersonInput(command) {
    if (!['input', 'mirror_input', 'display_input'].includes(command.op) || typeof command.tab_id !== 'string') return;
    if (command.action?.kind === 'selection' || hoverMove(command)) return;
    this.personInputAt.set(command.tab_id, Date.now());
    const inputKind = command.input?.kind === 'mirror' ? command.input.action?.kind : (command.input?.kind ?? command.action?.kind);
    if (!['move', 'leave', 'scroll', 'scroll_to', 'wheel', 'selection', 'focus', 'blur'].includes(inputKind)) {
      this.scheduleFormDraftCheckpoint(command.tab_id);
    }
  }
  async personQuiet(tabId, signal) {
    for (;;) {
      assertNotCancelled(signal);
      const wait = (this.personInputAt.get(tabId) ?? 0) + this.personIdleMs - Date.now();
      if (wait <= 0) { this.personInputAt.delete(tabId); return; }
      await delay(Math.min(wait, 250));
    }
  }
  // MP-08/MP-10/MP-11: background agent Tabs share the capture owner's wake-up lease.
  // An independent CDP enable is undone when a display releases its last capture.
  // Row 2285: viewer-only holds (`linger: false`) stay alive while the Tab is watched and
  // stop their background screencast as soon as the last viewer closes or parks.
  async holdBackground(tab, { linger = true } = {}) {
    this.requestedPlaybackTargets.delete(tab.target_id);
    let hold = this.backgroundHolds.get(tab.target_id);
    if (!hold) {
      hold = { pending: null, lease: null, tabId: tab.tab_id, usedAt: 0 };
      this.backgroundHolds.set(tab.target_id, hold);
      if (!this.keepTimer) { this.keepTimer = setInterval(() => void this.keepBackground(), BACKGROUND_KEEP_MS); this.keepTimer.unref?.(); }
    }
    if (linger) hold.usedAt = Date.now();
    await this.assertBackground(tab.target_id);
  }
  async releaseUnwatchedBackground(tabId) {
    if (!tabId) return;
    const tab = this.tabs.get(tabId);
    const hold = tab ? this.backgroundHolds.get(tab.target_id) : null;
    if (!hold || this.turnUsesTab(tabId) || this.agentBusy.has(tabId) || this.isTabWatched(tabId) || this.isTabTransferring(tab) || Date.now() - hold.usedAt <= this.backgroundIdleMs) return;
    await this.releaseBackground(tab.target_id);
    if (!this.backgroundHolds.size && this.keepTimer) { clearInterval(this.keepTimer); this.keepTimer = null; }
  }
  /** Row 665: whether `tab` is confirmed behind another active Tab in Chrome's window. */
  async isBackgroundTab(tab) {
    if (!tab) return false;
    const active = this.tabGroups ? (this.tabGroups.cachedActive?.() ?? await this.tabGroups.active?.().catch(() => null)) : this.activeTarget;
    return typeof active === 'string' && active.length > 0 && active !== tab.target_id;
  }
  isMirrorStreamWatching(stream, tabId = stream?.tab_id) {
    if (!stream || stream.tab_id !== tabId) return false;
    if (stream.hiddenAt === undefined) return true;
    if (stream.left) return false;
    // Row 1826: on a dark screen (plain flush:true without left:true) the foreground Tab rests its stream
    // while staying activeTarget; a hidden warm stream on a background Tab is not watched (Row 1484).
    const tab = this.tabs.get(tabId);
    return Boolean(tab && tab.target_id === this.activeTarget);
  }
  isDisplayWatching(stream, now = Date.now()) {
    if (!stream || stream.parked || stream.suspended || stream.expires <= now) return false;
    if (stream.regionTarget?.kind === 'region') {
      const parent = this.mirror?.streams?.get(stream.regionTarget.mirror_subscription_id);
      if (!parent || !this.isMirrorStreamWatching(parent, stream.tab_id)) return false;
    }
    return true;
  }
  /** Row 665: whether any live viewer (Mirror2 or unparked DisplayStream) is currently watching `tabId`. */
  isTabWatched(tabId) {
    for (const stream of this.mirror.streams.values()) if (this.isMirrorStreamWatching(stream, tabId)) return true;
    if (this.audio.hasTab(tabId)) return true;
    const now = Date.now();
    for (const stream of this.displays.values()) if (stream.tab_id === tabId && this.isDisplayWatching(stream, now)) return true;
    return false;
  }
  isTabBusy(tab) {
    if (!tab) return true;
    if (tab.target_id === this.activeTarget) return this.running > 0;
    return (this.tabRunning?.get(tab.tab_id) ?? 0) > 0;
  }
  releaseViewerBackgroundHold(tabId, now = Date.now()) {
    const tab = this.tabs.get(tabId);
    if (!tab || tab.target_id === this.activeTarget || !this.backgroundHolds.has(tab.target_id)) return;
    if (this.turnUsesTab(tabId) || this.isTabWatched(tabId) || this.agentBusy.has(tabId) || this.isTabTransferring(tab)) return;
    const lastAgent = this.unscopedAgentActivity?.get(tabId);
    if (lastAgent !== undefined && now - lastAgent < this.backgroundIdleMs) return;
    void this.releaseBackground(tab.target_id).catch(() => {});
  }
  stopUnwatchedCapture(tabId) {
    if (!tabId || this.isTabWatched(tabId)) return;
    const hasWatchingOrSuspendedDisplay = [...this.displays.values()].some(stream => stream.tab_id === tabId && (this.isDisplayWatching(stream) || (stream.suspended && !stream.parked)));
    if (!hasWatchingOrSuspendedDisplay) {
      void this.closeCompositors(tabId, { detachOnly: true }).catch(() => {});
      void this.closeRegionScreencasts(tabId).catch(() => {});
    }
  }
  noteMirrorViewer(tabId, isPhone) {
    if (!tabId) return;
    this.tabLastViewerPhone.set(tabId, Boolean(isPhone));
  }
  noteMirrorDropped(stream) {
    if (!stream?.tab_id) return;
    if (!this.isTabWatched(stream.tab_id)) {
      if (stream.hiddenAt === undefined && typeof stream.phone === 'boolean') this.tabLastViewerPhone.set(stream.tab_id, stream.phone);
      this.noteTabUnwatched(stream.tab_id);
    }
  }
  isTabLastViewedByPhone(tabId) {
    return Boolean(tabId && this.tabLastViewerPhone.get(tabId) === true);
  }
  unwatchedMediaPauseMsFor(tabId) {
    return this.isTabLastViewedByPhone(tabId) ? this.phoneUnwatchedMediaPauseMs : this.unwatchedMediaPauseMs;
  }
  shownIdleMsFor(tabId) {
    return this.isTabLastViewedByPhone(tabId) ? this.phoneShownIdleMs : this.shownIdleMs;
  }
  backgroundFreezeMsFor(tabId) {
    return this.isTabLastViewedByPhone(tabId) ? this.phoneBackgroundFreezeMs : this.backgroundFreezeMs;
  }
  noteMirrorHidden(tabId, stream) {
    if (!tabId) return;
    const tab = this.tabs.get(tabId);
    if (!tab || this.isTabWatched(tabId)) return;
    if (typeof stream?.phone === 'boolean') this.tabLastViewerPhone.set(tabId, stream.phone);
    void this.mirror.releaseHiddenRender?.(tabId);
    this.stopUnwatchedCapture(tabId);
    this.releaseViewerBackgroundHold(tabId);
    this.noteTabUnwatched(tabId);
  }
  onMirrorStreamShown(tabId) {
    if (!tabId) return;
    this.tabUnwatchedAt?.delete(tabId);
    const tab = this.tabs.get(tabId);
    if (!tab) return;
    this.mediaPausedTargets?.delete(tab.target_id);
    this.mediaCheckedTargets?.delete(tab.target_id);
    if (this.frozenTargets?.has(tab.target_id) || this.freezingTargets?.has(tab.target_id) || this.pausedMedia?.has(tab.target_id)) {
      void this.wakeForViewer(tab.target_id).catch(() => {});
    }
    this.resumeDeferredCrash(tab.target_id);
    if (this.activeTarget && tab.target_id !== this.activeTarget) void this.holdBackground(tab).catch(() => {});
  }
  /** Row 665: if a Tab that just left the foreground is still watched by a viewer, keep its renderer awake,
   * and immediately release any background capture lease held on the newly active Tab. */
  holdWatchedBackground(previousTarget) {
    if (this.activeTarget && this.backgroundHolds.has(this.activeTarget)) void this.assertBackground(this.activeTarget).catch(() => {});
    if (!previousTarget || previousTarget === this.activeTarget) return;
    const previousTab = [...this.tabs.values()].find(tab => tab.target_id === previousTarget);
    if (!previousTab) return;
    if (this.isTabWatched(previousTab.tab_id) || this.isTabTransferring(previousTab)) void this.holdBackground(previousTab, { linger: false }).catch(() => {});
    else {
      void this.mirror.releaseHiddenRender?.(previousTab.tab_id);
      this.releaseViewerBackgroundHold(previousTab.tab_id);
      this.noteTabUnwatched(previousTab.tab_id);
    }
  }
  // Releases the holds of idle Tabs past the linger and asserts the rest; no timer runs without a hold.
  async keepBackground() {
    for (const [target, hold] of this.backgroundHolds) {
      const tab = this.tabs.get(hold.tabId);
      if (this.agentBusy.has(hold.tabId)) hold.usedAt = Date.now();
      else if (!this.turnUsesTab(hold.tabId) && !this.isTabWatched(hold.tabId) && !this.isTabTransferring(tab) && Date.now() - hold.usedAt > this.backgroundIdleMs) {
        await this.releaseBackground(target);
        this.noteTabUnwatched(hold.tabId);
      }
    }
    if (!this.backgroundHolds.size) { clearInterval(this.keepTimer); this.keepTimer = null; }
    await this.assertBackground();
  }
  async assertBackground(only) {
    for (const [target, hold] of this.backgroundHolds) {
      if (only !== undefined && target !== only) continue;
      if (!hold.pending) hold.pending = (async () => {
        if (target === this.activeTarget) {
          const lease = hold.lease; hold.lease = null;
          await lease?.release();
          return;
        }
        const { connection, sessionId } = await this.browser.resolvePageTarget(target);
        if (this.backgroundHolds.get(target) !== hold) return;
        if (hold.lease?.connection !== connection || hold.lease?.sessionId !== sessionId) {
          const previous = hold.lease; hold.lease = null;
          await previous?.release().catch(() => {});
          const releaseFocus = await this.browser.inputCapture.hold(connection, sessionId);
          let releaseFrames;
          try { releaseFrames = await captureBackgroundRenderer(connection, target); }
          catch (error) { await releaseFocus().catch(() => {}); throw error; }
          const release = async () => { try { await releaseFrames(); } finally { await releaseFocus(); } };
          hold.lease = { connection, sessionId, release };
        }
        // A physical-focus observation may have suspended a shared display lease.
        await this.browser.inputCapture.run(connection, sessionId, async () => {});
      })().catch(() => {
        // A busy or detached renderer retries while its Tab remains registered.
      }).finally(() => { hold.pending = null; });
      await hold.pending;
    }
  }
  // A viewer stream that is not parked watches the owned window. The recording of an App's sound is no viewer.
  watched() {
    for (const stream of this.mirror.streams.values()) if (this.isMirrorStreamWatching(stream)) return true;
    const now = Date.now();
    return this.audio.size > (this.soundListener.on ? 1 : 0) || [...this.displays.values()].some(stream => this.isDisplayWatching(stream, now));
  }
  isTabActiveOrProtected(tab, now = Date.now()) {
    if (!tab) return true;
    if (this.isTabWatched(tab.tab_id)) return true;
    if ([...this.displays.values()].some(stream => !stream.parked && !stream.suspended && stream.source_kind === 'desktop')) return true;
    if (this.turnUsesTab(tab.tab_id) || this.agentBusy.has(tab.tab_id)) return true;
    if (this.backgroundHolds.has(tab.target_id)) return true;
    if ([...this.cardAnchors.values()].some(anchor => anchor.tab_id === tab.tab_id)) return true;
    const lastAgent = this.unscopedAgentActivity?.get(tab.tab_id);
    if (lastAgent !== undefined && now - lastAgent < this.backgroundIdleMs) return true;
    return false;
  }
  hasActiveDownload(tab) {
    if (!tab || !this.downloads?.records?.size) return false;
    for (const record of this.downloads.records.values()) {
      if (record.state === 'in_progress' && (record.tab_id === tab.tab_id || record.tab_id === null)) return true;
    }
    return false;
  }
  hasActiveUpload(tab) {
    if (!tab) return false;
    return Boolean(this.activeUploads?.has(tab.tab_id) || this.browser?.hasActiveUpload?.(tab.target_id));
  }
  isTabTransferring(tab) {
    return this.hasActiveDownload(tab) || this.hasActiveUpload(tab);
  }
  agentFreezeDeadline(tabId) {
    return (this.agentActivity.get(tabId) ?? -Infinity) + AGENT_FREEZE_IDLE_MS;
  }
  turnUsesTab(tabId) {
    for (const tabs of this.turnTabs.values()) if (tabs.has(tabId)) return true;
    return false;
  }
  releaseTurnTab(turn, tabId) {
    if (!this.turnTabs.get(turn)?.delete(tabId) || this.turnUsesTab(tabId)) return;
    this.releaseIdleAgentTab(tabId);
  }
  releaseIdleAgentTab(tabId, now = Date.now()) {
    const tab = this.tabs.get(tabId);
    if (!tab || this.turnUsesTab(tabId) || this.isTabWatched(tabId) || this.agentBusy.has(tabId) || this.isTabTransferring(tab)) return;
    const lastAgent = this.unscopedAgentActivity?.get(tabId);
    if (this.backgroundHolds.has(tab.target_id) && (lastAgent === undefined || now - lastAgent >= this.backgroundIdleMs)) {
      void this.releaseBackground(tab.target_id).catch(() => {});
      if (!this.backgroundHolds.size && this.keepTimer) { clearInterval(this.keepTimer); this.keepTimer = null; }
    }
    this.noteTabUnwatched(tabId, now);
  }
  noteAgentTabActivity(tab, now = Date.now(), turn) {
    if (!tab) return;
    // A navigation can finish after revocation. Never recreate the turn here.
    if (turn) this.turnTabs.get(turn)?.add(tab.tab_id);
    else this.unscopedAgentActivity.set(tab.tab_id, now);
    // Keep the 120 s post-use freeze grace for turn-scoped agent tabs as on main.
    this.agentActivity.set(tab.tab_id, now);
    this.tabUnwatchedAt.delete(tab.tab_id);
    this.mediaPausedTargets.delete(tab.target_id);
    this.mediaCheckedTargets.delete(tab.target_id);
  }
  noteTabUnwatched(tabId, now = Date.now()) {
    if (!tabId) return;
    const tab = this.tabs.get(tabId);
    if (!tab || this.isTabActiveOrProtected(tab, now)) return;
    if (!this.tabUnwatchedAt.has(tabId)) this.tabUnwatchedAt.set(tabId, now);
    this.scheduleUnwatchedCheck(undefined, now);
  }
  scheduleUnwatchedCheck(explicitDelayMs, now = Date.now()) {
    if (!this.browser || this.stopping || this.stopped) return;
    let nextAt = explicitDelayMs !== undefined ? now + Math.max(0, explicitDelayMs) : Infinity;
    if (explicitDelayMs === undefined) {
      for (const [tabId, unwatchedSince] of this.tabUnwatchedAt) {
        const tab = this.tabs.get(tabId);
        if (!tab || this.frozenTargets.has(tab.target_id) || this.isTabActiveOrProtected(tab, now)) continue;
        if (this.isTabTransferring(tab)) {
          nextAt = Math.min(nextAt, now + 1_000);
          continue;
        }
        if (!this.mediaCheckedTargets.has(tab.target_id) && !this.mediaPausedTargets.has(tab.target_id)) {
          nextAt = Math.min(nextAt, unwatchedSince + this.unwatchedMediaPauseMsFor(tabId));
        } else if (!this.isTabPlayingBackgroundAudio(tab)) {
          const freezeGrace = tab.target_id === this.activeTarget ? this.shownIdleMsFor(tabId) : this.backgroundFreezeMsFor(tabId);
          const baseAt = tab.target_id === this.activeTarget ? Math.max(this.usedAt, unwatchedSince) : unwatchedSince;
          nextAt = Math.min(nextAt, Math.max(baseAt + freezeGrace, this.agentFreezeDeadline(tabId)));
        }
      }
    }
    if (!Number.isFinite(nextAt)) return;
    if (this.unwatchedTimer && this.unwatchedTimerAt <= nextAt + 20) return;
    clearTimeout(this.unwatchedTimer);
    this.unwatchedTimerAt = nextAt;
    const delayMs = Math.max(10, nextAt - now);
    this.unwatchedTimer = setTimeout(() => {
      this.unwatchedTimer = null;
      this.unwatchedTimerAt = Infinity;
      if (!this.browser || this.stopping || this.stopped) return;
      this.freezing ??= this.freezeIdleShown().catch(() => {}).finally(() => {
        this.freezing = null;
        this.scheduleUnwatchedCheck();
      });
    }, delayMs);
    this.unwatchedTimer.unref?.();
  }
  withTargetFreeze(targetId, fn) {
    const run = Promise.resolve().then(fn);
    const wait = run.catch(() => {}).finally(() => {
      if (this.freezingByTarget?.get(targetId) === wait) this.freezingByTarget.delete(targetId);
    });
    this.freezingByTarget?.set(targetId, wait);
    return run;
  }
  shownTarget(stream) {
    return stream?.source_kind === 'desktop' ? this.activeTarget : this.tabs.get(stream?.tab_id)?.target_id;
  }
  rememberPausedMedia(tab, connection, sessionId) {
    if (!tab?.target_id) return;
    const watchedByViewer = this.isTabWatched(tab.tab_id)
      || [...this.displays.values()].some(stream => !stream.parked && !stream.suspended && stream.source_kind === 'desktop');
    if (watchedByViewer) {
      void connection.send('Runtime.evaluate', { expression: RESUME_VIDEO_EXPRESSION, userGesture: true, returnByValue: true }, sessionId).catch(() => {});
      return;
    }
    const frames = this.pausedMedia.get(tab.target_id) ?? new Map();
    frames.set(sessionId, connection);
    this.pausedMedia.set(tab.target_id, frames);
  }
  async wakeForViewer(targetId, wokenTarget) {
    if (!targetId) return;
    // A restore may already have woken this target before the viewer reattached.
    // Resume its media only after reattachment, even when it needs no second wake.
    if (targetId !== wokenTarget || this.frozenTargets?.has(targetId) || this.freezingByTarget?.has(targetId)) {
      await this.wakeTarget(targetId);
    }
    const paused = this.pausedMedia.get(targetId);
    if (!paused) return;
    this.pausedMedia.delete(targetId);
    for (const [sessionId, connection] of paused) {
      await this.resumePausedMedia(connection, sessionId);
    }
  }
  async resumePausedMedia(connection, sessionId) {
    const resume = () => connection.send(
      'Runtime.evaluate',
      { expression: RESUME_VIDEO_EXPRESSION, userGesture: true, returnByValue: true },
      sessionId,
    ).catch(() => {});
    // Page.setWebLifecycleState('frozen' -> 'active') leaves the RenderWidgetHost hidden until a
    // focus-emulation pulse restores visibility, otherwise Blink's video playback clock stays stalled.
    if (this.browser?.inputCapture?.run) {
      await this.browser.inputCapture.run(connection, sessionId, resume).catch(resume);
    } else {
      await resume();
    }
  }
  shouldAutoReloadCrashedTarget(targetId) {
    if (!targetId) return false;
    if (targetId === this.activeTarget) return true;
    const tab = [...this.tabs.values()].find(entry => entry.target_id === targetId);
    if (!tab) return false;
    return this.isTabWatched(tab.tab_id) || this.turnUsesTab(tab.tab_id) || this.agentBusy.has(tab.tab_id) || this.isTabBusy(tab);
  }
  resumeDeferredCrash(targetId) {
    if (targetId) this.browser?.rendererRecovery?.resumeDeferred?.(targetId);
  }
  async wakeTarget(targetId) {
    if (!targetId) return;
    if (targetId === this.activeTarget) await this.freezingShown?.catch?.(() => {});
    await this.freezingByTarget?.get(targetId)?.catch?.(() => {});
    this.mediaPausedTargets.delete(targetId);
    this.mediaCheckedTargets.delete(targetId);
    this.audioPlayingTargets.delete(targetId);
    this.domAudioTargets.delete(targetId);
    this.silentSince.delete(targetId);
    for (const tab of this.tabs.values()) {
      if (tab.target_id === targetId) this.tabUnwatchedAt.delete(tab.tab_id);
    }
    const frozen = this.frozenTargets.get(targetId);
    if (frozen) {
      this.frozenTargets.delete(targetId);
      if (this.frozen?.targetId === targetId) this.frozen = null;
      await frozen.connection.send('Page.setWebLifecycleState', { state: 'active' }, frozen.sessionId).catch(() => {});
      this.mirror.wakeTarget?.(targetId);
    }
  }
  shouldKeepBackgroundAudio(tab, { audioPlaying = 0, liveStreamPlaying = 0, pausedAudibleCount = 0, timedOut = false } = {}) {
    if (liveStreamPlaying > 0) return true;
    if (!tab || tab.muted) return false;
    if (audioPlaying > 0) return true;
    if (!tab.audible) return false;
    if (this.audioPlayingTargets.has(tab.target_id)) return true;
    return !timedOut && pausedAudibleCount === 0;
  }
  isTabPlayingBackgroundAudio(tab) {
    return Boolean(tab && !tab.muted && (this.audioPlayingTargets.has(tab.target_id) || tab.audible));
  }
  parsePauseVideoResult(evalResult) {
    const raw = evalResult?.result?.value;
    if (typeof raw === 'object' && raw !== null) {
      const pausedCount = Number(raw.paused ?? 0);
      const pausedAudibleCount = raw.pausedAudible !== undefined ? Number(raw.pausedAudible) : pausedCount;
      return { pausedCount, pausedAudibleCount, audioPlaying: Number(raw.audioPlaying ?? 0), liveStreamPlaying: Number(raw.liveStreamPlaying ?? 0), rememberedCount: Number(raw.remembered ?? 0) };
    }
    const pausedCount = Number(raw ?? 0);
    return { pausedCount, pausedAudibleCount: pausedCount, audioPlaying: 0, liveStreamPlaying: 0, rememberedCount: 0 };
  }
  async pauseMediaSession(targetId, connection, sid, pauseAudible = false, tabAudible = false) {
    const timedOutSentinel = Symbol('pause_media_timeout');
    const expression = pauseAudible || tabAudible ? pauseVideoExpression(pauseAudible, tabAudible) : PAUSE_VIDEO_EXPRESSION;
    const evalResult = await withinMs(
      connection.send('Runtime.evaluate', { expression, returnByValue: true }, sid, { timeoutMs: PAUSE_MEDIA_TIMEOUT_MS }),
      PAUSE_MEDIA_TIMEOUT_MS,
    ).then(value => (value === null ? timedOutSentinel : value));
    if (evalResult === timedOutSentinel) {
      throw Object.assign(new Error('CDP timed out: Runtime.evaluate'), { code: 'browser_cdp_timeout' });
    }
    return this.parsePauseVideoResult(evalResult);
  }
  // Pauses playing silent/muted <video> elements across the top document and any cross-origin OOPIF child sessions
  // (leaving audible <video>, <audio>, Web Audio music, and live MediaStream calls running per Row 1566 / 2285).
  async pauseMedia(targetId, connection, sessionId) {
    const tab = [...this.tabs.values()].find(entry => entry.target_id === targetId);
    const pauseAudible = Boolean(tab?.muted) || !this.isTabLastViewedByPhone(tab?.tab_id);
    const tabAudible = Boolean(tab?.audible && !tab?.muted);
    const childSessions = this.browser?.frameSessions?.sessionsForTarget?.(targetId, connection) ?? [];
    const sessions = [sessionId, ...childSessions.filter(sid => sid && sid !== sessionId)];
    const settled = await Promise.allSettled(sessions.map(sid => this.pauseMediaSession(targetId, connection, sid, pauseAudible, tabAudible)));
    let pausedCount = 0, pausedAudibleCount = 0, audioPlaying = 0, liveStreamPlaying = 0, rememberedCount = 0, succeeded = 0, timedOut = false;
    for (const [index, outcome] of settled.entries()) {
      if (outcome.status === 'fulfilled') {
        if (outcome.value.pausedCount > 0 || outcome.value.rememberedCount > 0) {
          this.rememberPausedMedia(tab, connection, sessions[index]);
        }
        succeeded++;
        pausedCount += outcome.value.pausedCount;
        pausedAudibleCount += outcome.value.pausedAudibleCount;
        audioPlaying += outcome.value.audioPlaying;
        liveStreamPlaying += outcome.value.liveStreamPlaying;
        rememberedCount += outcome.value.rememberedCount;
      } else if (outcome.reason?.code === 'browser_cdp_timeout') {
        timedOut = true;
        this.rememberPausedMedia(tab, connection, sessions[index]);
      }
    }
    const allTimedOut = succeeded === 0 && timedOut;
    return { pausedCount, pausedAudibleCount, audioPlaying, liveStreamPlaying, rememberedCount, timedOut: allTimedOut };
  }
  releaseParkedDisplayRenders(tabId) {
    if (!tabId) return Promise.resolve();
    const waits = [];
    for (const stream of this.displays.values()) {
      if (stream.tab_id === tabId && (stream.parked || stream.suspended) && typeof stream.releaseRegionRender === 'function') {
        waits.push(Promise.resolve(stream.releaseRegionRender()).catch(() => {}));
      }
    }
    return Promise.allSettled(waits);
  }
  async pauseUnwatchedMedia() {
    if (!this.browser) return;
    const now = Date.now();
    const liveTabIds = new Set(this.tabs.keys());
    const liveTargets = new Set([...this.tabs.values()].map(tab => tab.target_id));
    for (const id of this.tabUnwatchedAt.keys()) if (!liveTabIds.has(id)) this.tabUnwatchedAt.delete(id);
    for (const id of this.tabLastViewerPhone.keys()) if (!liveTabIds.has(id)) this.tabLastViewerPhone.delete(id);
    for (const tabs of this.turnTabs.values()) {
      for (const id of tabs) if (!liveTabIds.has(id)) tabs.delete(id);
    }
    for (const id of this.unscopedAgentActivity.keys()) if (!liveTabIds.has(id)) this.unscopedAgentActivity.delete(id);
    for (const id of this.agentActivity.keys()) if (!liveTabIds.has(id)) this.agentActivity.delete(id);
    for (const targetId of this.mediaPausedTargets) if (!liveTargets.has(targetId)) this.mediaPausedTargets.delete(targetId);
    for (const targetId of this.pausedMedia.keys()) if (!liveTargets.has(targetId)) this.pausedMedia.delete(targetId);
    for (const targetId of this.mediaCheckedTargets) if (!liveTargets.has(targetId)) this.mediaCheckedTargets.delete(targetId);
    for (const targetId of this.audioPlayingTargets) if (!liveTargets.has(targetId)) this.audioPlayingTargets.delete(targetId);
    for (const targetId of this.domAudioTargets) if (!liveTargets.has(targetId)) this.domAudioTargets.delete(targetId);
    for (const targetId of this.silentSince.keys()) if (!liveTargets.has(targetId)) this.silentSince.delete(targetId);
    for (const targetId of this.requestedPlaybackTargets.keys()) if (!liveTargets.has(targetId)) this.requestedPlaybackTargets.delete(targetId);
    for (const targetId of this.frozenTargets.keys()) if (!liveTargets.has(targetId)) this.frozenTargets.delete(targetId);
    if (this.frozen && (!liveTargets.has(this.frozen.targetId) || this.frozen.targetId !== this.activeTarget)) this.frozen = null;
    let needsReschedule = false;
    for (const tab of this.tabs.values()) {
      if (!this.browser) return;
      if (this.isDeferredUnloaded(tab.tab_id)) continue;
      if (this.isTabActiveOrProtected(tab, now)) {
        this.tabUnwatchedAt.delete(tab.tab_id);
        this.mediaPausedTargets.delete(tab.target_id);
        this.mediaCheckedTargets.delete(tab.target_id);
        this.audioPlayingTargets.delete(tab.target_id);
        this.domAudioTargets.delete(tab.target_id);
        this.silentSince.delete(tab.target_id);
        continue;
      }
      if (this.isTabTransferring(tab)) {
        this.tabUnwatchedAt.set(tab.tab_id, now);
        if (tab.target_id === this.activeTarget) this.usedAt = now;
        continue;
      }
      if (this.isTabBusy(tab)) continue;
      const unwatchedSince = this.tabUnwatchedAt.get(tab.tab_id);
      if (unwatchedSince === undefined) {
        this.tabUnwatchedAt.set(tab.tab_id, now);
        continue;
      }
      if (now - unwatchedSince < this.unwatchedMediaPauseMsFor(tab.tab_id) || this.mediaPausedTargets.has(tab.target_id) || this.frozenTargets.has(tab.target_id)) continue;
      try {
        await this.withTargetFreeze(tab.target_id, async () => {
          const { connection, sessionId } = await this.browser.resolvePageTarget(tab.target_id);
          if (!this.browser || this.isTabBusy(tab) || this.isTabActiveOrProtected(tab) || this.isTabTransferring(tab)) return;
          const res = await this.pauseMedia(tab.target_id, connection, sessionId);
          const { pausedCount, pausedAudibleCount, timedOut } = res;
          const hadDomAudio = this.domAudioTargets.has(tab.target_id);
          if (res.audioPlaying > 0) {
            this.domAudioTargets.add(tab.target_id);
            this.silentSince.delete(tab.target_id);
          } else {
            this.domAudioTargets.delete(tab.target_id);
            if (res.liveStreamPlaying > 0 || !tab.audible || tab.muted || pausedAudibleCount > 0) {
              this.silentSince.delete(tab.target_id);
            } else if (typeof this.tabGroups?.audibleTargets === 'function') {
              const nativeAudible = await this.tabGroups.audibleTargets().catch(() => null);
              const silent = Array.isArray(nativeAudible) && !nativeAudible.includes(tab.target_id);
              if (!silent) {
                this.silentSince.delete(tab.target_id);
              } else if (hadDomAudio) {
                this.silentSince.delete(tab.target_id);
                tab.audible = false;
                this.stateSignal.notify();
              } else {
                const nowSilent = Date.now();
                if (!this.silentSince.has(tab.target_id)) this.silentSince.set(tab.target_id, nowSilent);
                if (nowSilent - this.silentSince.get(tab.target_id) >= this.silentMediaMs) {
                  this.silentSince.delete(tab.target_id);
                  tab.audible = false;
                  this.stateSignal.notify();
                }
              }
            }
          }
          // Keep a tab that has confirmed background audio (audible <video>, <audio>, Web Audio, or live MediaStream call) unfrozen
          // even when a muted <video> (e.g. ad) is paused or a sibling OOPIF detaches; once audio ends, is paused, or muted,
          // start the normal idle grace from then. Never misclassify an unconfirmed all-timed-out pegged renderer as audio.
          const wasPlayingAudio = this.audioPlayingTargets.has(tab.target_id);
          const keepsAudio = this.shouldKeepBackgroundAudio(tab, res);
          if (keepsAudio) {
            this.audioPlayingTargets.add(tab.target_id);
          } else {
            this.audioPlayingTargets.delete(tab.target_id);
            if (pausedAudibleCount > 0 && tab.audible) {
              tab.audible = false;
              this.stateSignal.notify();
            }
            if (wasPlayingAudio) {
              const silentNow = Date.now();
              if (tab.target_id === this.activeTarget) this.usedAt = silentNow;
              else this.tabUnwatchedAt.set(tab.tab_id, silentNow);
              this.scheduleUnwatchedCheck(undefined, silentNow);
            }
          }
          if (!timedOut || !tab.audible || tab.muted) {
            this.mediaCheckedTargets.add(tab.target_id);
          }
          if (pausedCount > 0 && !keepsAudio && !wasPlayingAudio && this.browser && !this.isTabBusy(tab) && !this.isTabActiveOrProtected(tab) && !this.isTabTransferring(tab)) {
            if (Date.now() < this.agentFreezeDeadline(tab.tab_id)) {
              this.mediaPausedTargets.add(tab.target_id);
              if (pausedAudibleCount > 0 && tab.audible) {
                tab.audible = false;
                this.stateSignal.notify();
              }
              needsReschedule = true;
            } else {
              this.freezingTargets.add(tab.target_id);
              try {
                await this.mirror.releaseHiddenRender?.(tab.tab_id);
                await this.releaseParkedDisplayRenders(tab.tab_id);
                await this.releasingBackground.get(tab.target_id);
                if (!this.browser || this.isTabBusy(tab) || this.isTabActiveOrProtected(tab) || this.isTabTransferring(tab) || this.frozenTargets.has(tab.target_id)) return;
                await this.mirror.endTabWaits?.(tab.tab_id);
                if (!this.browser || this.isTabBusy(tab) || this.isTabActiveOrProtected(tab) || this.isTabTransferring(tab) || this.frozenTargets.has(tab.target_id)) return;
                await connection.send('Page.setWebLifecycleState', { state: 'frozen' }, sessionId);
                if (!this.browser || this.isTabBusy(tab) || this.isTabActiveOrProtected(tab) || this.isTabTransferring(tab)) {
                  await connection.send('Page.setWebLifecycleState', { state: 'active' }, sessionId).catch(() => {});
                  return;
                }
                const entry = { connection, sessionId, targetId: tab.target_id };
                this.mediaPausedTargets.add(tab.target_id);
                this.frozenTargets.set(tab.target_id, entry);
                if (tab.target_id === this.activeTarget) this.frozen = entry;
                if (pausedAudibleCount > 0 && tab.audible) {
                  tab.audible = false;
                  this.stateSignal.notify();
                }
              } finally {
                this.freezingTargets.delete(tab.target_id);
              }
            }
          }
        });
      } catch {
        // Closing or unavailable target is skipped; next idle tick retries if it stays unwatched.
      }
    }
    if (needsReschedule) this.scheduleUnwatchedCheck();
  }
  async freezeIdleBackground() {
    if (!this.browser) return;
    const now = Date.now();
    for (const tab of this.tabs.values()) {
      if (!this.browser) return;
      if (tab.target_id === this.activeTarget) continue;
      if (this.isDeferredUnloaded(tab.tab_id)) continue;
      if (this.frozenTargets.has(tab.target_id)) continue;
      if (this.isTabActiveOrProtected(tab, now)) {
        this.tabUnwatchedAt.delete(tab.tab_id);
        continue;
      }
      if (this.isTabTransferring(tab)) {
        this.tabUnwatchedAt.set(tab.tab_id, now);
        if (tab.target_id === this.activeTarget) this.usedAt = now;
        continue;
      }
      if (this.isTabBusy(tab)) continue;
      if (this.isTabPlayingBackgroundAudio(tab)) continue;
      const unwatchedSince = this.tabUnwatchedAt.get(tab.tab_id);
      if (unwatchedSince === undefined) {
        this.tabUnwatchedAt.set(tab.tab_id, now);
        continue;
      }
      if (now - unwatchedSince < this.backgroundFreezeMsFor(tab.tab_id)) continue;
      if (now < this.agentFreezeDeadline(tab.tab_id)) continue;
      try {
        await this.withTargetFreeze(tab.target_id, async () => {
          const { connection, sessionId } = await this.browser.resolvePageTarget(tab.target_id);
          if (!this.browser || this.isTabBusy(tab) || tab.target_id === this.activeTarget || this.isTabActiveOrProtected(tab) || this.isTabPlayingBackgroundAudio(tab) || this.isTabTransferring(tab) || this.frozenTargets.has(tab.target_id)) return;
          // If the tab was not yet checked for media (or reports audible), check once with a bounded timeout;
          // a non-audible pegged/loading renderer that times out still freezes directly without waiting on JS.
          let pausedAudibleCount = 0;
          if (!this.mediaCheckedTargets.has(tab.target_id) || (tab.audible && !tab.muted)) {
            const res = await this.pauseMedia(tab.target_id, connection, sessionId).catch(() => ({ pausedCount: 0, pausedAudibleCount: 0, audioPlaying: 0, liveStreamPlaying: 0, timedOut: true }));
            pausedAudibleCount = res.pausedAudibleCount;
            if (this.shouldKeepBackgroundAudio(tab, res)) {
              this.audioPlayingTargets.add(tab.target_id);
              if (res.audioPlaying > 0) { this.domAudioTargets.add(tab.target_id); this.silentSince.delete(tab.target_id); }
              return;
            }
            if (!res.timedOut || !tab.audible || tab.muted) this.mediaCheckedTargets.add(tab.target_id);
          }
          if (!this.browser || this.isTabBusy(tab) || tab.target_id === this.activeTarget || this.isTabActiveOrProtected(tab) || this.isTabTransferring(tab) || this.frozenTargets.has(tab.target_id)) return;
          this.freezingTargets.add(tab.target_id);
          try {
            await this.mirror.releaseHiddenRender?.(tab.tab_id);
            await this.releaseParkedDisplayRenders(tab.tab_id);
            await this.releasingBackground.get(tab.target_id);
            if (!this.browser || this.isTabBusy(tab) || tab.target_id === this.activeTarget || this.isTabActiveOrProtected(tab) || this.isTabTransferring(tab) || this.frozenTargets.has(tab.target_id)) return;
            await this.mirror.endTabWaits?.(tab.tab_id);
            if (!this.browser || this.isTabBusy(tab) || tab.target_id === this.activeTarget || this.isTabActiveOrProtected(tab) || this.isTabTransferring(tab) || this.frozenTargets.has(tab.target_id)) return;
            await connection.send('Page.setWebLifecycleState', { state: 'frozen' }, sessionId);
            if (!this.browser || this.isTabBusy(tab) || tab.target_id === this.activeTarget || this.isTabActiveOrProtected(tab) || this.isTabTransferring(tab)) {
              await connection.send('Page.setWebLifecycleState', { state: 'active' }, sessionId).catch(() => {});
              return;
            }
            this.frozenTargets.set(tab.target_id, { connection, sessionId, targetId: tab.target_id });
            if (pausedAudibleCount > 0 && tab.audible) {
              tab.audible = false;
              this.stateSignal.notify();
            }
          } finally {
            this.freezingTargets.delete(tab.target_id);
          }
        });
      } catch {
        // Closing or unavailable target is skipped; next idle tick retries if it stays unwatched.
      }
    }
  }
  async freezeIdleShown() {
    const activeTabBefore = this.activeTarget ? [...this.tabs.values()].find(tab => tab.target_id === this.activeTarget) : null;
    const activeUnwatchedBefore = activeTabBefore ? this.tabUnwatchedAt.get(activeTabBefore.tab_id) : undefined;
    await this.audio.reapIdle();
    await this.pauseUnwatchedMedia();
    await this.freezeIdleBackground();
    const freezeActive = async () => {
      const target = this.activeTarget;
      if (this.frozen && this.frozen.targetId !== target) this.frozen = null;
      const activeTab = target ? [...this.tabs.values()].find(tab => tab.target_id === target) : null;
      const idleSince = activeTab && activeTab === activeTabBefore && activeUnwatchedBefore !== undefined
        ? Math.max(this.usedAt, activeUnwatchedBefore)
        : this.usedAt;
      if (this.frozenTargets.has(target) || this.running || !this.browser || !target || this.watched() || Date.now() - idleSince < this.shownIdleMsFor(activeTab?.tab_id)) return;
      if (activeTab && Date.now() < this.agentFreezeDeadline(activeTab.tab_id)) return;
      if (activeTab && this.isTabTransferring(activeTab)) {
        const now = Date.now();
        this.tabUnwatchedAt.set(activeTab.tab_id, now);
        this.usedAt = now;
        return;
      }
      if (activeTab && (this.isTabActiveOrProtected(activeTab) || this.isTabPlayingBackgroundAudio(activeTab))) return;
      await this.withTargetFreeze(target, async () => {
        if (this.frozenTargets.has(target) || this.running || !this.browser || this.activeTarget !== target || this.watched()) return;
        if (activeTab && this.isTabTransferring(activeTab)) {
          const now = Date.now();
          this.tabUnwatchedAt.set(activeTab.tab_id, now);
          this.usedAt = now;
          return;
        }
        if (activeTab && (this.isTabActiveOrProtected(activeTab) || this.isTabPlayingBackgroundAudio(activeTab))) return;
        const { connection, sessionId } = await this.browser.resolvePageTarget(target);
        if (this.frozenTargets.has(target) || this.running || !this.browser || this.activeTarget !== target || this.watched()) return;
        if (activeTab && this.isTabTransferring(activeTab)) {
          const now = Date.now();
          this.tabUnwatchedAt.set(activeTab.tab_id, now);
          this.usedAt = now;
          return;
        }
        if (activeTab && (this.isTabActiveOrProtected(activeTab) || this.isTabPlayingBackgroundAudio(activeTab))) return;
        let pausedAudibleCount = 0;
        if (activeTab && (!this.mediaCheckedTargets.has(target) || (activeTab.audible && !activeTab.muted))) {
          const res = await this.pauseMedia(target, connection, sessionId).catch(() => ({ pausedCount: 0, pausedAudibleCount: 0, audioPlaying: 0, liveStreamPlaying: 0, timedOut: true }));
          pausedAudibleCount = res.pausedAudibleCount;
          if (this.shouldKeepBackgroundAudio(activeTab, res)) {
            this.audioPlayingTargets.add(target);
            if (res.audioPlaying > 0) { this.domAudioTargets.add(target); this.silentSince.delete(target); }
            return;
          }
          if (!res.timedOut || !activeTab.audible || activeTab.muted) this.mediaCheckedTargets.add(target);
        }
        if (this.frozenTargets.has(target) || this.running || !this.browser || this.activeTarget !== target || this.watched()) return;
        if (activeTab && this.isTabTransferring(activeTab)) {
          const now = Date.now();
          this.tabUnwatchedAt.set(activeTab.tab_id, now);
          this.usedAt = now;
          return;
        }
        if (activeTab && (this.isTabActiveOrProtected(activeTab) || this.isTabPlayingBackgroundAudio(activeTab))) return;
        this.freezingTargets.add(target);
        try {
          if (activeTab) {
            await this.mirror.releaseHiddenRender?.(activeTab.tab_id);
            await this.releaseParkedDisplayRenders(activeTab.tab_id);
            await this.mirror.endTabWaits?.(activeTab.tab_id);
          }
          if (this.frozenTargets.has(target) || this.running || !this.browser || this.activeTarget !== target || this.watched()) return;
          if (activeTab && (this.isTabTransferring(activeTab) || this.isTabActiveOrProtected(activeTab) || this.isTabPlayingBackgroundAudio(activeTab))) return;
          await connection.send('Page.setWebLifecycleState', { state: 'frozen' }, sessionId);
          if (!this.browser || this.running || this.activeTarget !== target || this.watched() || (activeTab && (this.isTabTransferring(activeTab) || this.isTabActiveOrProtected(activeTab)))) {
            await connection.send('Page.setWebLifecycleState', { state: 'active' }, sessionId).catch(() => {});
            return;
          }
          const entry = { connection, sessionId, targetId: target };
          this.frozen = entry;
          this.frozenTargets.set(target, entry);
          if (pausedAudibleCount > 0 && activeTab?.audible) {
            activeTab.audible = false;
            this.stateSignal.notify();
          }
        } finally {
          this.freezingTargets.delete(target);
        }
      });
    };
    const shown = freezeActive().catch(() => {}).finally(() => { if (this.freezingShown === shown) this.freezingShown = null; });
    this.freezingShown = shown;
    await shown;
  }
  async wakeShown() {
    await this.freezingShown?.catch?.(() => {});
    if (this.activeTarget) await this.freezingByTarget?.get(this.activeTarget)?.catch?.(() => {});
    const frozen = this.frozen;
    if (!frozen) return;
    this.frozen = null;
    if (frozen.targetId) {
      this.frozenTargets.delete(frozen.targetId);
      this.mediaPausedTargets.delete(frozen.targetId);
      this.mediaCheckedTargets.delete(frozen.targetId);
    }
    await frozen.connection.send('Page.setWebLifecycleState', { state: 'active' }, frozen.sessionId).catch(() => {});
    if (frozen.targetId) this.mirror.wakeTarget?.(frozen.targetId);
  }
  async releaseBackground(targetId) {
    const hold = this.backgroundHolds.get(targetId);
    if (!hold) return;
    this.backgroundHolds.delete(targetId);
    const done = (async () => {
      await hold.pending;
      await hold.lease?.release().catch(() => {});
    })().finally(() => { if (this.releasingBackground.get(targetId) === done) this.releasingBackground.delete(targetId); });
    this.releasingBackground.set(targetId, done);
    await done;
  }
  async requestNow(command, { signal, inputGuard, nativeDisplay } = {}) {
    command = this.admittedOffer(command);
    const scope = command.observed_by ?? (command.focused_agent ? "focused-agent" : "adapter");
    assertNotCancelled(signal);
    if (command.op.startsWith("mirror_") && !featureOn("CHARIOX_KERNEL_BROWSER_MIRROR")) throw new Error("MP-08: DOM mirror disabled");
    if (command.op.startsWith("display_") && !featureOn("CHARIOX_KERNEL_BROWSER_DISPLAY")) throw new Error("MD-DISPLAY: display disabled");
    if (command.op === "stop") return this.stop();
    if (command.op === "rest") {
      if (!command._agent_input || !command._agent_turn) throw new UserDomainRefusal("not_granted");
      const tab = this.ownedTab(command);
      this.releaseTurnTab(command._agent_turn, tab.tab_id);
      return { tab_id: tab.tab_id, released: true };
    }
    if (command.op === "signed_in_sites") {
      if (!this.browser || !this.isBrowserLive(this.browser)) {
        return { state: "stopped", sites: [] };
      }
      const connection = await this.browser.ensureConnection();
      return listSignedInSites(connection);
    }
    if (command.op === "sign_out_site") {
      const site = normalizeSignOutSite(command.site);
      if (!this.browser || !this.isBrowserLive(this.browser)) {
        return { state: "stopped", site, cleared_cookies: 0, sites: [] };
      }
      const connection = await this.browser.ensureConnection();
      const keepaliveSession = this.keepaliveTarget
        ? await this.browser.ensureTargetSession(connection, this.keepaliveTarget, { seedFrame: false }).catch(() => null)
        : null;
      const tabUrls = [...this.tabs.values()].map(tab => tab.url).filter(url => typeof url === "string");
      const out = await signOutSite(connection, site, { keepaliveSession, tabUrls });
      if (this.formDrafts.clearSite(site)) await this.save().catch(() => {});
      return out;
    }
    if (command.op === "configureWebBotAuth") {
      if (typeof command.tab_id !== "string" || !command.tab_id) throw new Error("invalid Web Bot Auth tab id");
      await this.start({ signal });
      const tab = this.tabs.get(command.tab_id);
      const result = await this.browser.configureWebBotAuth(command.tab_id, command.signer, tab?.target_id);
      if (disablesWebBotAuth(command.signer)) this.webBotAuthProjects.delete(command.tab_id);
      else if (this.browser.webBotAuth?.byTab.has(command.tab_id)) this.webBotAuthProjects.set(command.tab_id, command.signer.project_id);
      await this.resumeWebBotAuthRestore(command.tab_id, { allowUnsigned: disablesWebBotAuth(command.signer) });
      await this.save();
      return result;
    }
    // MP-11: observation never launches/relaunches the browser.
    await this.start({ signal, allowStart: !["cancel_download", "dialog", "state", "snapshot", "screenshot", "save", "wait", "unsubscribe", "display_subscribe", "display_attach", "display_suspend", "display_resume", "display_park", "display_film", "display_input_target", "resize", "note_selection", "pointer_cursor", "mirror_subscribe", "mirror_next", "mirror_close", "chrome_window_follow", "popup_region", "audio_subscribe", "audio_set_speaker"].includes(command.op) });
    assertNotCancelled(signal);
    if (["start", "state", "open", "navigate", "mirror_subscribe", "display_subscribe", "snapshot", "screenshot"].includes(command.op)) {
      await this.checkKeychainNavWaiting();
    }
    const browserAtStart = this.browser;
    if (this.protection.unknown) throw new Error("MD-5: observation registry unavailable");
    // A modal blocks renderer evaluation. Read and answer from the controller's
    // CDP event state, never from a reconciliation that waits on that renderer.
    if (command.op === "cancel_download") {
      const tab = this.tabs.get(command.tab_id);
      if (!tab || command.generation !== this.generation) throw new UserDomainRefusal("stale_reference");
      await this.downloads.cancel(command.download_id, tab.tab_id);
      return this.observe(this.tabState(), null, scope);
    }
    if (command.op === "dialog") {
      const tab = this.tabs.get(command.tab_id);
      if (command.generation !== this.generation || !tab || tab.document_id !== command.document_id ||
          typeof command.dialog_id !== "string" || !this.browser.dialogDefaults?.current(tab.target_id, command.dialog_id, command.document_id)) {
        throw new BrowserActionError("browser_dialog_invalid", "browser dialog is no longer pending; read the current browser state");
      }
      await this.browser.handleDialog({ ...command, target_id: tab.target_id }, { signal });
      this.stateSignal.notify();
      return this.observe(this.tabState(), null, scope);
    }
    // MP-08/MP-10: the kernel's navigate/subscribe preflight reads only its own Tab
    // live; an all-tab reconcile waits for every busy (loading) page.
    if (command.op === "state" && typeof command.tab_id === "string") {
      const tab = await this.displayTarget(command);
      this.observed = ++this.observations; // newest observation, as at a navigation commit
      return this.observe(this.tabState(), tab, scope);
    }
    // The reconcile below would wait on the busy renderer that parked this observer's input.
    if (command.op === "state" && this.busyInputs.parked(scope)) return this.parkedState(scope);
    // PERF_AUDIT 4.2.2/4.2.6: the window a person's Chrome UI input left, read outside the input lane.
    if (command.op === "chrome_window_follow") return this.arbiter?.follow ? this.arbiter.follow(command) : {};
    if (command.op === "popup_region") return resolveCardRegion(this, command, scope, signal);
    // Protocol 556: the signal count is taken before the read, so a change during it wakes the next wait.
    const stateSignal = command.state_wait === true ? this.stateSignal.count : null;
    // Protocol 540: a viewer's state read right after an address-bar key sees the list Chrome opened.
    if (["start", "state"].includes(command.op)) {
      const state = this.observe(await (command.op === "state" ? this.readState({ signal }) : this.reconcile()), null, scope);
      return command.state_wait === true ? { ...state, _state_signal: stateSignal } : state;
    }
    const agentRequest = command.focused_agent || command._agent_input;
    if (agentRequest && ["open", "navigate"].includes(command.op) && extensionManagementUrl(command.url)) throw new Error(EXTENSIONS_REFUSED);
    // Regular Room agents open tabs in the background so they never steal the person's tab;
    // Row 1373: an Assistant opening a page for the person carries kernel-trusted `_bring_to_front`.
    if (command.op === "open") {
      const bringToFront = command._bring_to_front === true;
      const background = Boolean(agentRequest) && !bringToFront;
      const grantPlayback = Boolean(agentRequest && bringToFront && navigationUrl(command.url) !== "about:blank");
      if (!background) await this.tabGroups?.personSelection?.().catch(() => {});
      const wantInlineMirror = !agentRequest && command.mirror_subscribe && typeof command.mirror_subscribe === "object" && featureOn("CHARIOX_KERNEL_BROWSER_MIRROR");
      const deferSession = Boolean(wantInlineMirror && navigationUrl(command.url) !== "about:blank");
      const preholdFocus = wantInlineMirror && !deferSession ? { release: null } : null;
      let opened;
      let loadError = null;
      let mirrorSubscription = null;
      try {
        opened = await this.open(command.url, command.tab_id, { signal, downloadSession: command._download_session, background, preholdFocus, deferSession, awaitNavigation: Boolean(agentRequest), grantRequestedPlayback: grantPlayback });
        const deferredSession = opened.deferredSession === true;
        if (deferredSession) delete opened.deferredSession;
        if (opened.load_error) {
          loadError = opened.load_error;
          delete opened.load_error;
        }
        if (!this.chromeWindows?.bound?.tabbed?.isCurrent?.()) {
          const hasChromeDisplay = [...this.displays.values()].some(d => ['browser_chrome', 'browser_auxiliary', 'browser_window'].includes(d.regionTarget?.kind));
          if (hasChromeDisplay) await this.rebindWindows();
          else void this.rebindWindows().catch(() => {});
        }
        const tab = this.tabs.get(opened.tab_id);
        if (!agentRequest && tab && navigationUrl(command.url) !== "about:blank" &&
            (deferredSession || opened.still_loading || !tab.url || tab.url === "about:blank")) {
          this.watchKeychainNavigation(tab, this.browser, navigationUrl(command.url));
        }
        if (agentRequest && tab) this.noteAgentTabActivity(tab, Date.now(), command._agent_turn);
        if (grantPlayback && tab) {
          if (loadError) this.requestedPlaybackTargets.delete(tab.target_id);
          else if (!opened.still_loading) {
            await this.settleRequestedPlayback(tab.target_id, tab.document_id || this.browser?.documentIdsByTarget?.get(tab.target_id) || null, { failed: false });
          }
        }
        if (background && tab) {
          // A page that has not arrived cannot confirm its hold yet; the answer does not wait for that.
          const held = this.holdBackground(tab).catch(() => {});
          if (!opened.still_loading) await held;
        }
        if (wantInlineMirror && !deferredSession && tab) {
          if (this.browser === browserAtStart && this.tabs.get(tab.tab_id)?.target_id === tab.target_id && !signal?.aborted) {
            const totalBudgetMs = Number.isFinite(this.inlineOpenMirrorMs) ? Math.max(0, this.inlineOpenMirrorMs) : 220;
            const deadline = performance.now() + totalBudgetMs;
            const abortPromise = signal
              ? new Promise(resolve => { if (signal.aborted) resolve('aborted'); else signal.addEventListener('abort', () => resolve('aborted'), { once: true }); })
              : null;
            const raceBounded = async (promise, maxMs) => {
              const ms = Math.max(0, Math.min(maxMs, deadline - performance.now()));
              if (ms <= 0 || signal?.aborted) return { timedOut: true };
              let timer;
              const timeout = new Promise(resolve => { timer = setTimeout(() => resolve({ timedOut: true }), ms); });
              const racers = [promise.then(value => ({ timedOut: false, value }), () => ({ timedOut: true })), timeout];
              if (abortPromise) racers.push(abortPromise.then(() => ({ timedOut: true })));
              try { return await Promise.race(racers); } finally { clearTimeout(timer); }
            };
            const remainingMs = deadline - performance.now();
            if (remainingMs >= 20 && this.browser === browserAtStart && this.tabs.get(tab.tab_id)?.target_id === tab.target_id && !signal?.aborted) {
              // Bound optional Mirror2 registration (including renderer focus-emulation hold and inline snapshot)
              // so a busy renderer or cancellation never stalls Open or reaches Open's browser-reset path.
              const subPromise = Promise.resolve().then(() => this.mirror.subscribe({
                ...command.mirror_subscribe,
                inline_wait_ms: Math.max(0, Math.min(160, Math.floor(remainingMs - 40))),
                _known_visible: true,
                _await_navigation: navigationUrl(command.url) !== "about:blank",
                op: "mirror_subscribe",
                tab_id: tab.tab_id,
                generation: this.generation,
              }, scope));
              const settled = await raceBounded(subPromise, remainingMs);
              if (!settled.timedOut && settled.value && !signal?.aborted && this.browser === browserAtStart && this.tabs.get(tab.tab_id)?.target_id === tab.target_id) {
                mirrorSubscription = settled.value;
              } else {
                // Release any subscription that finishes after the bound or after cancellation.
                void subPromise.then(late => { if (late?.subscription_id) this.mirror.drop(late.subscription_id); }, () => {});
              }
            }
            if (this.browser === browserAtStart && this.tabs.get(tab.tab_id)?.target_id === tab.target_id) opened = { ...this.tabState(), tab_id: tab.tab_id };
          }
        }
      } finally {
        void preholdFocus?.promise?.then(release => release?.().catch(() => {}), () => {});
      }
      const observed = this.observe(opened, null, scope);
      const reply = mirrorSubscription ? { ...observed, mirror_subscription: mirrorSubscription } : observed;
      return agentRequest && loadError ? { ...reply, load_failed: true, navigation_error: loadError } : reply;
    }
    for (const stream of this.displays.values()) if (Date.now() > stream.expires) await this.removeDisplay(stream);
    if(['display_suspend','display_resume'].includes(command.op)){
      if(command.focused_agent||command._agent_input)throw new UserDomainRefusal('not_granted');
      const binding=stream=>this.displayResumeBinding(stream,signal);
      if (command.op === 'display_resume') {
        const stream = this.displays.get(command.subscription_id);
        let wokenTarget;
        if (stream) {
          const tid = this.shownTarget(stream);
          const subTab = stream.tab_id ? this.tabs.get(stream.tab_id) : null;
          await this.wakeTarget(tid);
          wokenTarget = tid;
          this.resumeDeferredCrash(tid);
          if (subTab) await this.resumeDeferredRestore(stream.tab_id);
        }
        const resumed = await this.displaySessions.resume(command.subscription_id,scope,command.generation,binding);
        if (stream && !this.isDeferredUnloaded(stream.tab_id)) await this.wakeForViewer(this.shownTarget(stream), wokenTarget);
        await stream?.ensureRegionRender?.();
        if (stream && stream.source_kind !== 'desktop' && !stream.parked && !stream.suspended) {
          const subTab = stream.tab_id ? this.tabs.get(stream.tab_id) : null;
          if (subTab && subTab.target_id !== this.activeTarget && !this.isDeferredUnloaded(stream.tab_id)) {
            void this.holdBackground(subTab, { linger: false }).catch(() => {});
          }
        }
        return resumed;
      }
      const stream = this.displays.get(command.subscription_id);
      const suspended = await this.displaySessions.suspend(command.subscription_id,scope,command.generation,binding);
      await stream?.releaseRegionRender?.();
      this.releaseViewerBackgroundHold(stream?.tab_id);
      this.noteTabUnwatched(stream?.tab_id);
      return suspended;
    }
    // P1 (protocol 720): the viewer parks its Tab display while the DOM mirror paints; a commit unparks it.
    if(command.op==='display_park'){
      if(command.focused_agent||command._agent_input)throw new UserDomainRefusal('not_granted');
      let stream;
      try { stream = this.displaySessions.require(command.subscription_id, scope, command.generation); }
      catch (error) {
        if (command.watch === true && error instanceof UserDomainRefusal && error.race === 'display_retired') {
          throw new UserDomainRefusal('stale_epoch', 'display_retired');
        }
        throw error;
      }
      if(typeof command.parked!=='boolean')throw new UserDomainRefusal('stale_reference','display_retired');
      // The kernel pump parks an unwatched display (`watch`): no capture, source paused, and each park renews the host
      // binding's 60 s expiry. A viewer's own park (DOM mirror painting) is the Tab's next commit to clear.
      const willUnpark = !command.parked && !(command.watch === true ? stream.viewParked : stream.watchParked);
      let wokenTarget;
      if (willUnpark) {
        const tid = this.shownTarget(stream);
        const subTab = stream.tab_id ? this.tabs.get(stream.tab_id) : null;
        await this.wakeTarget(tid);
        wokenTarget = tid;
        this.resumeDeferredCrash(tid);
        if (subTab) await this.resumeDeferredRestore(stream.tab_id);
      }
      if(stream.source_kind==='desktop')await this.desktopDisplay.park(stream,command.parked);
      else stream.park(command.parked,command.watch===true);
      this.cpuGovernor?.setParked(stream.subscription_id, Boolean(stream.parked));
      if (stream.parked) {
        await stream.releaseRegionRender?.();
        this.stopUnwatchedCapture(stream.tab_id);
        await this.releaseUnwatchedBackground(stream.tab_id);
        this.releaseViewerBackgroundHold(stream.tab_id);
        this.noteTabUnwatched(stream.tab_id);
      } else {
        if (willUnpark && !this.isDeferredUnloaded(stream.tab_id)) await this.wakeForViewer(this.shownTarget(stream), wokenTarget);
        const subTab = stream.tab_id ? this.tabs.get(stream.tab_id) : null;
        if (subTab && subTab.target_id !== this.activeTarget && !this.isDeferredUnloaded(stream.tab_id)) {
          void this.holdBackground(subTab, { linger: false }).catch(() => {});
        }
        await stream.ensureRegionRender?.();
      }
      stream.lastCreditAt=Date.now();stream.expires=Date.now()+60_000;this.armDisplayExpiry(stream);
      return {generation:this.generation,parked:Boolean(stream.parked)};
    }
    // Row 1363: the phone's own page puts this region's film below its hole, or takes its pictures back.
    if(command.op==='display_film')return filmBelow(this,command,scope);
    // Row 871: a viewer reports whether its Browser view has focus so CPU-bound fallback keeps the focused view at full rate.
    if(command.op==='display_focus'){
      if(command.focused_agent||command._agent_input)throw new UserDomainRefusal('not_granted');
      const stream=this.displaySessions.require(command.subscription_id,scope,command.generation);
      if(typeof command.focused!=='boolean')throw new UserDomainRefusal('stale_reference','display_retired');
      stream.viewFocused=command.focused;
      this.cpuGovernor?.setFocused(stream.subscription_id, command.focused);
      return {generation:this.generation,focused:stream.viewFocused};
    }
    // A Tab display is a crop of the browser's own display. A browser without one would answer with a CDP display at the
    // viewer's layout size, which no viewer accepts as a Tab display: it says once that it never can.
    if (command.op === 'display_subscribe' && command.tab_display === true && !this.chromium.desktop?.binding?.()) {
      throw Object.assign(Error('MP-08: region video needs the browser\'s own display'), { capabilityRefusal: 'tab_display_no_desktop' });
    }
    // The crop is H.264 only. Unlike a browser without a display this can change, so the viewer may ask again at its next navigation.
    if (command.op === 'display_subscribe' && command.tab_display === true && !this.h264) {
      throw Object.assign(Error('MP-08: tab video needs H.264, which is off on this machine'), { capabilityRefusal: 'tab_display_h264_off' });
    }
    if (command.op === 'display_subscribe' && typeof command.tab_id === 'string') {
      if (command.prefetch !== undefined && typeof command.prefetch !== 'boolean') {
        throw new Error('MP-11: display prefetch negotiation');
      }
      if (command.generation !== this.generation) throw new UserDomainRefusal("stale_epoch");
      const subTab = this.tabs.get(command.tab_id);
      if (command.prefetch === true && this.deferredRestoreTabs.has(command.tab_id)) {
        if (!subTab) throw new UserDomainRefusal("stale_reference", "display_retired");
        throw Object.assign(new Error('MP-11: deferred tab cannot be prewarmed'), { race: 'deferred_tab' });
      }
      if (subTab && !agentRequest) {
        await this.wakeTarget(subTab.target_id);
        this.resumeDeferredCrash(subTab.target_id);
        await this.resumeDeferredRestore(command.tab_id);
      }
    }
    // MP-08/MP-10/MP-11: allocated536 default fallback never resizes the owned desktop.
    // The visible-page adapter attests H.264; an offer without it (no decoder, VP8/VP9 only) takes the CDP display below.
    // Row 665: a background Tab (not tab_display) skips native visible-page capture and falls through to CDP DisplayStream.
    if(command.op==='display_subscribe'&&!command.target&&command.codecs?.includes?.('avc1.420033')&&this.chromium.desktop?.binding?.()){
      const background=command.tab_display!==true&&await this.isBackgroundTab(this.tabs.get(command.tab_id));
      if(!background){
        try{return await this.initialPush(command,await subscribeVisiblePage(this,command,scope,signal));}
        catch(error){const png=pngFallbackCommand(error,command);if(!png)throw error;this.timing('native_visible_page_png_fallback',timestamp());command=png;}
      }
    }
    if(command.op==='display_subscribe'&&command.target) {
      const {subscribeRegion}=await import('./kernel-browser-display-regions.mjs');
      return this.initialPush(command,await subscribeRegion(this,command,scope,signal));
    }
    if(command.op==='display_input_target'||command.op==='input'&&command.binding_id) {
      const {regionInput,regionInputTarget}=await import('./kernel-browser-display-regions.mjs');
      return command.op==='display_input_target'?regionInputTarget(this,command,scope,signal):regionInput(this,command,scope,signal);
    }
    if(command.op==='mirror_subscribe') {
      if (command.prefetch !== undefined && typeof command.prefetch !== 'boolean') {
        throw new Error('MP-11: mirror prefetch negotiation');
      }
      if (command.audience !== undefined && command.audience !== 'owner') {
        throw new Error('MP-11: mirror audience is kernel-owned');
      }
      let resumed = false;
      if (typeof command.tab_id === 'string') {
        if (command.generation !== this.generation) throw new UserDomainRefusal("stale_epoch");
        const subTab = this.tabs.get(command.tab_id);
        if (command.prefetch === true && this.deferredRestoreTabs.has(command.tab_id)) {
          if (!subTab) throw new UserDomainRefusal("stale_reference", "mirror_retired");
          throw Object.assign(new Error('MP-11: deferred tab cannot be prewarmed'), { race: 'deferred_tab' });
        }
        if (subTab && !agentRequest) {
          await this.wakeTarget(subTab.target_id);
          this.resumeDeferredCrash(subTab.target_id);
          resumed = await this.resumeDeferredRestore(command.tab_id);
        }
      }
      const awaitNavigation = resumed || (typeof command.tab_id === 'string' && this.deferredRestoreTabs.has(command.tab_id));
      const result = await this.mirror.subscribe(awaitNavigation ? { ...command, _await_navigation: true } : command, scope);
      if (typeof command.tab_id === 'string' && !this.isDeferredUnloaded(command.tab_id)) await this.wakeForViewer(this.tabs.get(command.tab_id)?.target_id);
      return result;
    }
    if(command.op==='mirror_next') return this.mirror.next(command,scope,{signal});
    if(command.op==='mirror_close') {
      const stream = this.mirror.require(command.subscription_id,scope,command.generation);
      const tabId = stream?.tab_id;
      this.mirror.drop(command.subscription_id, { releaseBackground: false });
      this.stopUnwatchedCapture(tabId);
      await this.releaseUnwatchedBackground(tabId);
      this.releaseViewerBackgroundHold(tabId);
      this.noteTabUnwatched(tabId);
      return {closed:true};
    }
    const encodedCapture = command.op === "screenshot" && typeof command.display_subscription_id === "string";
    if (encodedCapture || command.op === "display_attach" || (command.op === "unsubscribe" && this.displays.has(command.subscription_id))) {
      const stream = this.displays.get(command.display_subscription_id ?? command.subscription_id);
      if (stream && stream.observed_by !== scope) throw new UserDomainRefusal("not_granted");
      if (!stream || command.generation !== this.generation) throw new UserDomainRefusal(command.push ? 'stale_epoch' : 'stale_reference', 'display_retired');
      if(stream.source_kind==='desktop')return this.desktopDisplay.request(command,scope,{signal});
      if (command.op === "unsubscribe") { const tabId = stream.tab_id; await this.removeDisplay(stream); this.stopUnwatchedCapture(tabId); await this.releaseUnwatchedBackground(tabId); this.releaseViewerBackgroundHold(tabId); this.noteTabUnwatched(tabId); return { generation: this.generation, unsubscribed: true }; }
      if(stream.suspended)throw new UserDomainRefusal('stale_reference','display_suspended');
      stream.lastCreditAt=Date.now();
      stream.expires = Date.now() + 60_000;
      this.armDisplayExpiry(stream);
      if (command.op === "display_attach") {
        const paced = stream.source_kind === 'region' && (!stream.regionTarget || stream.regionTarget.kind === 'region');
        return { attached: true, generation: this.generation, ...(stream.initial_push ? { initial_push: true } : {}), ...(paced ? { paced: true } : {}) };
      }
      const {displayCredit, displayPushCredit} = await import('./kernel-browser-display-credit.mjs');
      return command.push ? displayPushCredit(this, stream, command, signal) : displayCredit(this, stream, command, signal);
    }
    if (command.op === "unsubscribe") throw new UserDomainRefusal("stale_reference", "display_retired");
    // Explicit physical input already names an observed tab/document. Read
    // that live target directly; whole-tab discovery still runs afterward.
    // Per-dispatch document/cancellation and secret-focus checks remain below.
    // MP-08/MP-10: a navigation or a selection note reads only its own Tab's live document: a full
    // all-tab reconcile waits for busy (loading) pages and held the mutation lane.
    // The wait re-reads its Tab on every look, so it follows a navigation instead of binding to one document.
    if (command.op === "wait") {
      if (!agentRequest) throw new UserDomainRefusal("not_granted");
      if (typeof command.tab_id === "string") {
        const waitTab = this.tabs.get(command.tab_id);
        this.noteAgentTabActivity(waitTab, Date.now(), command._agent_turn);
        await this.wakeTarget(waitTab?.target_id);
        this.resumeDeferredCrash(waitTab?.target_id);
        await this.resumeDeferredRestore(command.tab_id);
        if (waitTab) {
          const waitArriving = this.browser?.arrivingTargets?.has(waitTab.target_id) === true;
          const held = this.holdBackground(waitTab).catch(() => {});
          if (!waitArriving) await raceNotCancelled(held, signal);
        }
      }
      return waitForPage(this, command, scope, signal);
    }
    const historyKey = command.op === 'input' && command.input?.kind === 'key' && ['BrowserBack', 'BrowserForward'].includes(command.input?.key);
    // Key modifiers use the CDP integer bitmask (Alt=1, Control=2, Meta=4, Shift=8).
    const inputKey = command.op === 'input' && command.input?.kind === 'key' ? command.input.key : null;
    const hasAccelModifier = command.op === 'input' && typeof command.input?.modifiers === 'number' && (command.input.modifiers & 6) !== 0;
    const isReloadKey = inputKey === 'BrowserReload' || inputKey === 'F5'
      || (typeof inputKey === 'string' && inputKey.toLowerCase() === 'r' && hasAccelModifier);
    const crashedTab = (command.op === 'navigate' || isReloadKey)
      && command.generation === this.generation
      && this.tabs.has(command.tab_id)
      && this.browser?.rendererRecovery?.crashed?.has(this.tabs.get(command.tab_id).target_id);
    // A person's address names no page: one typed while the Tab's page is still opening goes ahead, whichever page is there by then.
    // An agent's address does the same while the next page is still on its way: no page is there to be named.
    const arriving = this.browser?.arrivingTargets?.has(this.tabs.get(command.tab_id)?.target_id) === true;
    const anyDocument = command.op === "navigate" && (!agentRequest || arriving) && typeof command.document_id !== "string";
    // Only interrupt a restore for a key that can actually move this tab.
    // A renderer waiting on the saved URL cannot answer Page.getFrameTree.
    const saved = historyKey && this.tabHistory.savedNavigationState(command.tab_id);
    const historyStep = saved && (inputKey === 'BrowserBack' ? saved.can_go_back : saved.can_go_forward)
      && (typeof command.document_id !== 'string' || command.document_id === this.tabs.get(command.tab_id)?.document_id);
    const opening = historyStep && this.resumingRestoreTabs?.get(command.tab_id);
    if (historyStep && (opening || this.deferredRestoreTabs?.get(command.tab_id)?.navigated)) {
      const owned = this.ownedTab(command);
      try {
        await this.waitForDeferredCommit(owned.tab_id, signal, INPUT_DOCUMENT_WAIT_MS);
      } catch (error) {
        if (error.code !== "browser_cdp_timeout") throw error;
        const { connection, sessionId } = await this.browser.resolvePageTarget(owned.target_id);
        assertNotCancelled(signal);
        await connection.send("Page.stopLoading", {}, sessionId);
      }
      if (opening) await opening;
    }
    let tab = crashedTab
      ? (() => {
          const owned = this.ownedTab(command);
          const liveDoc = this.browser.documentIdsByTarget?.get(owned.target_id);
          return liveDoc && liveDoc !== owned.document_id ? { ...owned, document_id: liveDoc } : owned;
        })()
      : command.op === 'input' && (typeof command.document_id === 'string' || historyKey) || ['navigate', 'resize', 'note_selection', 'pointer_cursor', 'save'].includes(command.op)
      ? await slowMark(this.timing, 'input_wait display_target', anyDocument ? this.openingTarget(command) : this.displayTarget(command,nativeInputDocumentTarget(this,command,scope,nativeDisplay),INPUT_DOCUMENT_WAIT_MS))
      // Show tab, native mute, and audio subscribe need only the owned Tab under its generation, never a read of every page's renderer.
      : ['show_tab', 'mute', 'audio_subscribe', 'audio_set_speaker'].includes(command.op) ? this.ownedTab(command) : await this.target(command);
    assertNotCancelled(signal);
    await this.wakeTarget(tab.target_id);
    let restoredHistoryDocument;
    const waitForCommit = ['snapshot', 'screenshot', 'note_selection', 'pointer_cursor', 'save'].includes(command.op);
    if ((this.isDeferredUnloaded(tab.tab_id) || this.resumingRestoreTabs?.has(tab.tab_id) || (waitForCommit && this.deferredRestoreTabs?.has(tab.tab_id))) && !['close', 'mute', 'resize', 'navigate', 'show_tab', 'display_subscribe'].includes(command.op)) {
      // A history key addresses the saved tab. Only its own resting document
      // can follow this wake to the restored page.
      const resting = historyKey && typeof command.document_id === "string" && this.isDeferredUnloaded(tab.tab_id)
        && command.document_id === this.deferredRestoreTabs.get(tab.tab_id).blankDocId;
      const resumed = await this.resumeDeferredRestore(tab.tab_id, { waitForCommit, historyKey: historyStep, signal });
      tab = this.tabs.get(tab.tab_id) ?? tab;
      const liveDoc = this.browser.documentIdsByTarget?.get(tab.target_id);
      if (typeof liveDoc === "string" && liveDoc && tab.document_id !== liveDoc) tab.document_id = liveDoc;
      if (resting && resumed) restoredHistoryDocument = tab.document_id;
    }
    if (!['close', 'navigate', 'mute', 'show_tab', 'display_subscribe'].includes(command.op) && !isReloadKey) {
      this.browser?.rendererRecovery?.resumeDeferred?.(tab.target_id);
    }
    if (agentRequest && ["input", "navigate"].includes(command.op) && extensionManagementUrl(tab.url)) throw new Error(EXTENSIONS_REFUSED);
    // An agent's Tab runs at full speed behind the shown one; the person's own input to it goes first.
    if (agentRequest) this.noteAgentTabActivity(tab, Date.now(), command._agent_turn);
    // Row 1373: skip the background hold on an Assistant foreground `navigate` (matching `open`).
    if (agentRequest && !(command.op === "navigate" && command._bring_to_front === true)) {
      const held = this.holdBackground(tab).catch(() => {});
      if (!arriving) await held;
    }
    if (agentRequest && command.op === "input" && !command._person_idle_checked) await this.personQuiet(tab.tab_id, signal);
    if(command.op==='resize')return resizeBrowserPage(this,tab,command,signal);
    if (["navigate", "input"].includes(command.op)) this.downloads.bind(tab, command._download_session);
    const binding = { target_id: tab.target_id, document_id: tab.document_id };
    if (command.op === "display_subscribe") return this.initialPush(command, await reserveDisplay(this,async()=>{
      if (!featureOn("CHARIOX_KERNEL_BROWSER_DISPLAY")) throw new Error("MD-DISPLAY: display disabled");
      if (!Array.isArray(command.codecs) || !command.codecs.includes("png") || command.codecs.length > 8 ||
        !Number.isInteger(command.bitrate) || command.bitrate < 500_000 || command.bitrate > 64_000_000 ||
        ![1, 2].includes(command.device_scale_factor) || this.displays.size >= maxDisplays) throw new Error("MD-DISPLAY: invalid display negotiation");
      // MP-08/MP-10/MP-11: observation never changes the native page density.
      const scale = this.viewport().device_scale_factor;
      this.scales.set(tab.tab_id, scale);
      const id = `host-display-${randomUUID()}`;
      const codec=command.codecs.includes('avc1.420033')?'avc1.420033':command.codecs.find(c=>['vp8','vp09.00.50.08','vp09.00.40.08','vp09.00.10.08','avc1.420033'].includes(c))??'png';
      const {DisplayStream} = await import('./kernel-browser-display.mjs');
      const {BrowserEncoder} = await import('./kernel-browser-webcodecs.mjs');
      // Row 332: the Tab's whole-page video sizes its rate by its picture (areaBitrate).
      const size = this.pageSize(tab.tab_id);
      const stream = new DisplayStream({ whole_page: true, relay_binary:command.codecs.includes('chariox-relay-binary-v96'), subscription_id: id, tab_id: tab.tab_id, observed_by: scope, bitrate: command.bitrate, device_scale_factor: scale, codec, css_width:size.width, css_height:size.height, dependencies:command.codecs.includes('chariox-video-dependencies-v1'),stripes:command.codecs.includes('chariox-stripes-v1')&&['avc1.420033','vp8'].includes(codec) }, { timing:this.timing,encoder:new BrowserEncoder(this.browser,tab.target_id) });
      stream.viewFocused = command.focused !== false;
      this.displays.set(id, stream);
      this.cpuGovernor?.register(id, { focused: stream.viewFocused, parked: Boolean(stream.parked) });
      this.timing('display_subscribe_whole_page', timestamp());
      this.armDisplayExpiry(stream);
      if (tab.target_id !== this.activeTarget && !this.isDeferredUnloaded(tab.tab_id)) void this.holdBackground(tab, { linger: false }).catch(() => {});
      return { generation: this.generation, subscription_id: id, codec, bitrate: command.bitrate, device_scale_factor: scale, css_width: size.width, css_height: size.height };
    }));
    if (command.op === "close") {
      this.clearKeychainNavWaiting(tab.target_id);
      this.requestedPlaybackTargets.delete(tab.target_id);
      this.browser?.rendererRecovery?.forget?.(tab.target_id);
      // The closed Tab can no longer be restored as the selection (MP-08/MP-10).
      const intent = this.pendingActive;
      if (intent && intent.tab_id === tab.tab_id) this.pendingActive = null;
      this.mirror.removeTab(tab.tab_id);this.tabHistory.delete(tab.tab_id);this.layouts.delete(tab.tab_id);this.layoutRevisions.delete(tab.tab_id);this.watchedWindows.delete(tab.tab_id);
      await this.audio.retireTarget(tab.target_id, "tab_closed");
      for (const [id, stream] of [...this.displays]) if (stream.tab_id === tab.tab_id && !['browser_chrome', 'browser_auxiliary', 'browser_window'].includes(stream.regionTarget?.kind)) { clearTimeout(stream.timer); this.displays.delete(id); this.cpuGovernor?.unregister(id); await stream.close(); }
      await this.closeCompositors(tab.tab_id);if(this.foreground.tab===tab.tab_id)this.foreground.reset();
      this.sampleLanes.delete(tab.tab_id);
      this.scales.delete(tab.tab_id);
      this.inputEpochs.delete(tab.tab_id);
      this.scrolling.delete(tab.tab_id);
      dropAsyncWheels(this.browser, tab.target_id);
      this.personInputAt.delete(tab.tab_id);
      this.pausedMedia.delete(tab.target_id);
      this.releaseBackground(tab.target_id);
      if (this.tabs.size > 1 && (this.activeTarget === tab.target_id || !this.activeTarget)) {
        const list = [...this.tabs.values()];
        const idx = list.findIndex(t => t.tab_id === tab.tab_id);
        const fallback = idx > 0 ? list[idx - 1] : list[idx + 1];
        if (fallback?.target_id && fallback.target_id !== tab.target_id) {
          const connection = await this.browser.ensureConnection().catch(() => null);
          if (connection?.isOpen?.() !== false) await connection?.send("Target.activateTarget", { targetId: fallback.target_id }).catch(() => {});
        }
      }
      try {
        await this.browser.manageTab({ ...binding, action: "close" }, { signal });
      } catch (error) {
        // Row 1219: a human closing a tab that redirected between target() and manageTab() refreshes once instead of refusing.
        if (agentRequest || error?.code !== "stale_document_reference") throw error;
        const fresh = await this.target(command);
        await this.browser.manageTab({ target_id: fresh.target_id, document_id: fresh.document_id, action: "close" }, { signal });
      }
      await this.browser.clearWebBotAuth?.(tab.tab_id);
      this.webBotAuthProjects.delete(tab.tab_id);
      this.webBotAuthRestoreUrls.delete(tab.tab_id);
      this.restoredOpeners.delete(tab.tab_id);
      this.quarantinedRestoreUrls.delete(tab.tab_id);
      this.deferredRestoreTabs.delete(tab.tab_id);
      this.savedFavicons.delete(tab.tab_id);
      this.pendingRestoreUrls.delete(tab.tab_id);
      for (const observed of this.observedDocuments.values()) observed.delete(tab.tab_id);
      for (const references of this.cardReferences.values()) references.delete(tab.tab_id);
      for (const [id, anchor] of this.cardAnchors) if (anchor.tab_id === tab.tab_id) forgetCardAnchor(this, id);
      const state = await this.reconcile();
      await this.rebindWindows();
      this.stateSignal.notify();
      return state;
    }
    // Row 1347 / Row 2272: subscribe a remote viewer to per-tab Opus audio frames;
    // host speakers stay silent when speaker === false (no same-computer viewer on this tab).
    if (command.op === "audio_subscribe") {
      if (agentRequest) throw new UserDomainRefusal("not_granted", "browser audio is for remote viewers");
      return this.audio.subscribe({
        tab_id: tab.tab_id,
        target_id: tab.target_id,
        generation: this.generation,
        speaker: command.speaker !== false,
      });
    }
    if (command.op === "audio_set_speaker") {
      if (agentRequest) throw new UserDomainRefusal("not_granted", "browser audio is for remote viewers");
      if (typeof command.speaker !== "boolean") {
        throw new BrowserActionError("invalid_request", "audio_set_speaker requires boolean speaker");
      }
      const applied = await this.audio.setSpeaker(tab.target_id, command.speaker);
      return { tab_id: tab.tab_id, generation: this.generation, speaker: command.speaker, applied };
    }
    // Row 502 (protocol 1026): mute or unmute a Tab through Chromium's native tab mute state (both people and agents).
    if (command.op === "mute") {
      if (typeof command.muted !== "boolean") throw new Error("MD-2: mute requires boolean muted");
      if (typeof this.tabGroups?.setMuted !== "function") {
        throw new BrowserActionError("browser_action_failed", "Tab muting requires the kernel browser tab extension; restart the browser and retry");
      }
      const applied = await this.tabGroups.setMuted(tab.target_id, command.muted);
      if (applied === null) throw new UserDomainRefusal("stale_reference", "display_retired");
      tab.muted = Boolean(applied);
      if (tab.muted) {
        tab.audible = false;
        this.audioPlayingTargets.delete(tab.target_id);
        this.domAudioTargets.delete(tab.target_id);
        this.silentSince.delete(tab.target_id);
        this.mediaCheckedTargets.delete(tab.target_id);
        this.requestedPlaybackTargets.delete(tab.target_id);
        if (!this.isTabWatched(tab.tab_id)) {
          const muteNow = Date.now();
          if (tab.target_id === this.activeTarget) this.usedAt = muteNow;
          else this.tabUnwatchedAt.set(tab.tab_id, muteNow);
          this.scheduleUnwatchedCheck(undefined, muteNow);
        }
      }
      this.stateSignal.notify();
      void this.save().catch(() => {});
      return this.observe(this.tabState(), null, scope);
    }
    // Protocol 986: a person's "Show tab" (a card's button, Follow agent) makes Chrome itself show the Tab. An agent never may.
    if (command.op === "show_tab") {
      if (agentRequest) throw new UserDomainRefusal("not_granted");
      await this.retireNativeForeground(tab.target_id);
      await this.tabGroups?.personSelection?.();
      const watchedEntry = this.watchedWindows.get(tab.tab_id);
      if (watchedEntry && watchedEntry.slotIndex > 0 && typeof this.tabGroups?.assignWatchedWindow === "function") {
        const previousWindowId = watchedEntry.windowId;
        await this.freeMainWatchedSlot(tab.tab_id);
        if (this.tabs.get(tab.tab_id)?.target_id !== tab.target_id) throw new UserDomainRefusal("stale_reference", "display_retired");
        const size = this.pageSize?.(tab.tab_id) ?? geometry;
        const promoted = await this.tabGroups.assignWatchedWindow(
          tab.target_id,
          0,
          size.width,
          size.height + chromeBandHeight,
          pageBound.headed.side,
          pageBound.headed.side + chromeBandHeight,
        ).catch(() => null);
        if (promoted?.main && this.watchedWindows.get(tab.tab_id) === watchedEntry) {
          watchedEntry.slotIndex = 0;
          watchedEntry.windowId = promoted.window_id;
          this.chromeWindows?.retireWindow?.(previousWindowId, "view_promoted");
        }
      }
      try { await (await this.browser.ensureConnection()).send("Target.activateTarget", { targetId: tab.target_id }); }
      catch (error) { throw /no target/i.test(error?.message) ? new UserDomainRefusal("stale_reference", "display_retired") : error; }
      this.pendingActive = null;
      // The answer names the Tab Chrome now shows: wait (bounded) until its own report agrees.
      // When the tabGroups extension is absent, Target.activateTarget already confirmed the activation.
      let confirmed = !this.tabGroups;
      for (const end = performance.now() + (this.tabGroups ? SHOW_TAB_WAIT_MS : 0); performance.now() < end;) {
        if (confirmed = await this.nativeFront(tab).catch(() => true)) break;
        await delay(20);
      }
      // Chrome's own report is the active identity, whether or not the page read below finishes; a reconcile begun earlier cannot undo it.
      if (confirmed) {
        const previousTarget = this.activeTarget;
        if (previousTarget && previousTarget !== tab.target_id) this.requestedPlaybackTargets.delete(previousTarget);
        this.activeTarget = tab.target_id; this.observed = ++this.observations;
        this.holdWatchedBackground(previousTarget);
        await this.wakeForViewer(tab.target_id);
        this.browser?.rendererRecovery?.resumeDeferred?.(tab.target_id);
        await this.resumeDeferredRestore(tab.tab_id);
        void this.save().catch(() => {});
      }
      return this.observe(await withinMs(this.reconcile(), SHOW_TAB_OBSERVE_MS) ?? this.tabState(), null, scope);
    }
    if (command.op === "navigate") {
      dropAsyncWheels(this.browser, tab.target_id);
      this.browser?.deferredOpenOptionsByTarget?.delete(tab.target_id);
      this.pausedMedia.delete(tab.target_id);
      // MP-08/MP-10/MP-11: a human navigation selects this owned desktop tab.
      // Row 1373: an Assistant navigating a person-scope tab (`_bring_to_front`) also activates it.
      // Retire native claims before physical focus can show a different page.
      const bringToFront = command._bring_to_front === true;
      if (bringToFront) {
        const alreadyFront = this.activeTarget === tab.target_id && (!this.chromium.desktop || await this.nativeFront(tab, { cached: true }).catch(() => false));
        if (!alreadyFront) {
          await this.retireNativeForeground(tab.target_id);
          await this.tabGroups?.personSelection?.().catch(() => {});
          this.foreground.reset();
          await this.closeCompositors();
          await (await this.browser.ensureConnection()).send("Target.activateTarget", { targetId: tab.target_id });
          const previousTarget = this.activeTarget;
          if (previousTarget && previousTarget !== tab.target_id) this.requestedPlaybackTargets.delete(previousTarget);
          this.activeTarget = tab.target_id;
          this.observed = ++this.observations;
          this.pendingActive = null;
          this.holdWatchedBackground(previousTarget);
          await this.releaseBackground(tab.target_id).catch(() => {});
          void this.save().catch(() => {});
        }
      } else if (this.chromium.desktop && !command._agent_input && !command.focused_agent) {
        const alreadyFront = this.activeTarget === tab.target_id && await this.nativeFront(tab, { cached: true }).catch(() => false);
        if (!alreadyFront) {
          this.foreground.reset(); await this.closeCompositors();
          await this.browser.manageTab({ ...binding, action: 'activate' }, { signal });
        }
      }
      const requestedUrl = navigationUrl(command.url);
      // Reloading a held-back or lazily restored tab from the client toolbar sends navigate(about:blank); resume its saved URL instead.
      const deferredBg = this.deferredRestoreTabs.get(tab.tab_id);
      const targetUrl = requestedUrl === "about:blank" ? (this.quarantinedRestoreUrls.get(tab.tab_id) ?? deferredBg?.url ?? requestedUrl) : requestedUrl;
      const grantPlayback = Boolean(agentRequest && bringToFront && !tab.muted && targetUrl !== "about:blank");
      if (grantPlayback) {
        this.armRequestedPlayback(tab.target_id, { previousDocumentId: this.browser.documentIdsByTarget?.get(tab.target_id) ?? tab.document_id ?? null });
      } else {
        this.requestedPlaybackTargets.delete(tab.target_id);
      }
      const navigated = await this.browser.navigate({ ...binding, url: targetUrl, anyDocument, reportLoadError: Boolean(agentRequest), ...(!agentRequest ? { timeout_ms: HUMAN_NAVIGATE_TIMEOUT_MS } : {}) }, { signal })
        .catch(async error => {
          if (!navigationStillLoading(error)) {
            if (grantPlayback) this.requestedPlaybackTargets.delete(tab.target_id);
            throw error;
          }
          if (agentRequest) {
            const classified = await this.classifyKeychainWaiting(error, this.isBrowserLive(this.browser), { targetId: tab.target_id, requireCookieBlock: true });
            if (classified?.code === "browser_macos_keychain_waiting") {
              if (grantPlayback) this.requestedPlaybackTargets.delete(tab.target_id);
              throw classified;
            }
          }
          return { still_loading: true };
        });
      const loadError = agentRequest ? (navigated?.load_error ?? null) : null;
      const withLoadError = (observed) => (loadError ? { ...observed, load_failed: true, navigation_error: loadError } : observed);
      // MP-08/MP-10: answer at commit, like a browser's address bar; the page loads
      // into attached views and later state reads reconcile its title.
      if (navigated?.download_started) {
        if (grantPlayback) this.requestedPlaybackTargets.delete(tab.target_id);
        return this.observe(this.tabState(), null, scope);
      }
      if (grantPlayback && !navigated?.still_loading) {
        await this.settleRequestedPlayback(tab.target_id, navigated?.document_id ?? this.browser?.documentIdsByTarget?.get(tab.target_id) ?? null, { failed: Boolean(loadError) });
      }
      const wasDeferred = this.webBotAuthRestoreUrls.delete(tab.tab_id);
      const wasDeferredBg = this.deferredRestoreTabs.delete(tab.tab_id);
      const wasQuarantined = this.quarantinedRestoreUrls.delete(tab.tab_id);
      if (!(wasDeferredBg && requestedUrl === "about:blank")) this.savedFavicons.delete(tab.tab_id);
      this.pendingRestoreUrls.delete(tab.tab_id);
      if ((wasQuarantined || wasDeferredBg) && requestedUrl === "about:blank") {
        this.tabHistory.noteTabCreated(tab.tab_id, targetUrl);
      } else {
        this.tabHistory.noteExplicitNavigate(tab.tab_id, { trimInitialBlank: wasDeferred || wasDeferredBg || wasQuarantined, targetUrl });
      }
      this.header.invalidate(tab.tab_id);
      this.restoredOpeners.delete(tab.tab_id);
      const stored = this.tabs.get(tab.tab_id);
      // Reading the pages waits for the same server: answer with what is known, later state reads bring the new document.
      if (navigated?.still_loading) {
        const wasBlankOrPending = !stored?.url || stored.url === "about:blank" || this.keychainPendingUrls?.has(tab.target_id);
        if (!agentRequest && targetUrl !== "about:blank") this.watchKeychainNavigation(tab, this.browser, targetUrl);
        if (stored && (wasDeferred || wasDeferredBg || wasQuarantined || (!agentRequest && wasBlankOrPending && targetUrl !== "about:blank"))) {
          stored.url = targetUrl;
          if (stored.title === "about:blank") stored.title = "";
        }
        return { ...this.observe(this.tabState(), null, scope), still_loading: true };
      }
      if (!stored || typeof navigated?.document_id !== 'string' || !navigated.document_id) return withLoadError(this.observe(await this.reconcile(), null, scope));
      // A redirect commits another address: read the committed target, fenced to this document.
      const committed = await this.displayTarget({ generation: this.generation, tab_id: tab.tab_id });
      if (committed.document_id !== navigated.document_id) return withLoadError(this.observe(await this.reconcile(), null, scope));
      if (!stored.url && typeof navigated.url === "string" && navigated.url) stored.url = navigated.url;
      this.observed = ++this.observations; // an older in-flight reconcile cannot restore the previous document
      return withLoadError(this.observe(this.tabState(), null, scope));
    }
    if (command.op === "note_selection") return this.observe({ generation:this.generation, observation:await this.browser.observeNote({ ...binding, ...(command.quote ? {quote:command.quote} : {}) }) },tab,scope);
    if (command.op === "pointer_cursor") {
      const page = this.pageSize(tab.tab_id);
      if (!Number.isSafeInteger(command.x) || !Number.isSafeInteger(command.y) || command.x < 0 || command.y < 0 || command.x >= page.width || command.y >= page.height) throw new Error("MP-08: pointer cursor point outside the page");
      return { generation: this.generation, cursor: await this.browser.pointerCursor({ ...binding, x: command.x, y: command.y }) };
    }
    if (command.op === "save") {
      if (!agentRequest) throw new UserDomainRefusal("not_granted");
      return this.observe(await saveResource(this, tab, command, signal), tab, scope);
    }
    if (command.op === "snapshot") {
      const snapshot = await this.browser.snapshot(binding);
      await rememberCardReferences(this, scope, tab, snapshot);
      const page = this.pageSize(tab.tab_id);
      const openerLost = this.openerLostOnRestart(tab);
      const savedOpener = openerLost ? this.restoredOpenerId(tab.tab_id) : null;
      return this.observe({
        generation: this.generation,
        tab_id: tab.tab_id,
        snapshot,
        page_size: { css_width: page.width, css_height: page.height },
        ...(openerLost ? {
          opener_lost_on_restart: true,
          ...(savedOpener && this.tabs.has(savedOpener) ? { opener_tab_id: savedOpener } : {}),
          popup_interrupted_reason: POPUP_OPENER_LOST_REASON,
        } : {}),
      }, tab, scope);
    }
    if (command.op === "input") {
      // Human toolbar BrowserBack/BrowserForward keys target the tab's live loader without a
      // prior state poll; explicit document_id and agent inputs keep strict document fencing.
      const toolbarHistoryKey = historyKey && !agentRequest && command.document_id == null;
      const observed = restoredHistoryDocument ?? command.document_id ?? (command.focused_agent ? null : toolbarHistoryKey ? tab.document_id : this.observedDocuments.get(scope)?.get(tab.tab_id));
      if (!observed || observed !== tab.document_id) throw new UserDomainRefusal("stale_reference");
      // Reloading a crash-quarantined tab resumes its saved URL instead of reloading about:blank.
      if (isReloadKey && this.quarantinedRestoreUrls.has(tab.tab_id) && tab.url === 'about:blank') {
        const resumed = await this.resumeQuarantinedRestore(tab.tab_id);
        if (resumed.still_loading) return { ...this.observe(this.tabState(), null, scope), still_loading: true };
        return this.observe(await this.reconcile(), null, scope);
      }
      if (isReloadKey && this.browser?.rendererRecovery?.crashed?.has(tab.target_id)) {
        await this.browser.manageHistory({ target_id: tab.target_id, document_id: tab.document_id, action: 'reload' }, { signal });
        return this.observe(await this.reconcile(), null, scope);
      }
      const at = timestamp();
      let dispatched = false, uploadResult, historyUrl = null, stillLoading = false, contextMenu = null, hasMirrorFocused = false, mirrorFocused = null;
      // MD-DISPLAY-02/04: input retires exact verification through its epoch.
      // MP-08/MP-10: all physical input keeps bounded video dependencies.
      // Retiring an encoded row on each key forces an IDR and can delay echo
      // behind its byte budget. Epochs still retire exact work; policy/document
      // retirement still closes the source/producer and resets every row.
      // Review #1072 P2: the Tab inventory is taken once, at dispatch. Reading it again after the
      // acknowledgement would count a popup adopted meanwhile as known and give the opener its focus back.
      let selection = null;
      const rememberSelection = () => {
        // MP-08/MP-10/MP-11: CDP can type into a background window. Its
        // admitted human selection supersedes older native restore intent.
        if (agentRequest || command._agent_input || command.focused_agent || passiveMirrorInput(command)) return;
        // A newer observation that adopted a popup retired this intent for good.
        if (selection && (this.pendingActive === selection || this.adoptedByInput.has(selection))) return;
        const intent = this.pendingActive;
        // The cached target can still match while a late native window fold
        // changed Chrome's selection. Reconcile checks the live native target
        // before activating, so ordinary keys do not refocus an active tab.
        selection = {tab_id:tab.tab_id,until:intent?.until ?? Date.now(),known:selection?.known ?? new Set([...this.tabs.values()].map(known => known.target_id))};
        if (!agentRequest) this.pendingActive = selection;
      };
      const onDispatch = () => {
        if (dispatched) return;
        dispatched = true;
        rememberSelection();
        this.inputChangedAt.set(tab.tab_id, performance.now());
        this.timing.event?.('input_dispatch',{at,input:this.inputCount=(this.inputCount??0)+1,kind:inputKinds[command.input?.kind]??0});
        this.inputEpochs.set(tab.tab_id, (this.inputEpochs.get(tab.tab_id) ?? 0) + 1);
        (nativeDisplay?.regionSource??this.compositors.get(tab.tab_id)?.source)?.wake?.();
      };
      try {
        // MP-08/MP-10/MP-11: agent and ordinary input must await CDP's ack,
        // including the lifetime of hidden-target focus emulation. Only an
        // admitted human viewer with a live display lease owns the fast path.
        const viewerActive=()=>viewerPageInputActive(this,command,scope);
        // MP-08/MP-10/MP-11: the input grant and document fence admit drags too; a DOM mirror needs no video lease.
        // Review #1016 P1: native whole-page input only while this Tab is Chrome's active Tab. A click, key or wheel
        // notch reads the owner snapshot, which Chrome's activation, resize and detach events retire; a miss reads live.
        // MP-08/MP-10/MP-11: a preview handover flush must follow actual CDP input ACKs, not an asynchronous XTest receipt.
        const kind=command.input?.kind;
        const handoverOrdered=[...this.mirror.streams.values()].some(s=>s.tab_id===tab.tab_id&&s.scope===scope&&s.navigationPreview);
        const mirrorWheelActive=!agentRequest&&!command._agent_input&&!command.focused_agent&&kind==='mirror'&&command.input.action?.kind==='scroll'&&[...this.mirror.streams.values()].some(s=>s.tab_id===tab.tab_id&&s.scope===scope);
        const candidate=handoverOrdered||kind==='mirror'||historyKey?null:(nativeDisplay?visiblePageInputSource(this,nativeDisplay,tab,scope):this.compositors.get(tab.tab_id)?.source);
        const refusedBy=handoverOrdered?'handover':!candidate?.attested?'attested':!viewerActive()?'viewer':
          !await slowMark(this.timing,'input_wait native_front',this.nativeFront(tab,{cached:['click','key','scroll'].includes(kind)}))?'front':null;
        const owned=refusedBy?null:candidate;
        // Diagnostics: the path a viewer's input took, or the gate that left it to CDP (`not_called`: the input
        // itself is not native, such as a chord, a key without page focus or a mirror-resolved target).
        let path=refusedBy??'not_called';
        const failed=error=>{path=error?.code==='native_input_uncertain'?'uncertain':'refused';throw error;};
        // A native key answers synchronously; a click or wheel notch answers with a promise.
        const traced=native=>(...args)=>{
          let done;
          try{done=native(...args);}catch(error){failed(error);}
          if(typeof done?.then!=='function'){path=done?'native':'refused';return done;}
          return done.then(ok=>{path=ok?'native':'refused';return ok;},failed);
        };
        const nativeWheel=viewerActive()&&owned?.attested&&typeof owned.wheel==='function'?traced((x,y,dx,dy)=>viewerActive()&&owned.wheel(x,y,dx,dy)):null;
        const nativeClick=viewerActive()&&owned?.attested&&typeof owned.click==='function'?traced((x,y)=>{if(!viewerActive())return false;this.arbiter.pageFocused();return owned.click(x,y);}):null;
        const nativeKey=viewerActive()&&owned?.attested&&typeof owned.key==='function'?traced((keysym,shift)=>viewerActive()&&owned.key(keysym,shift)):null;
        const documentCurrent=(nativeKey&&command.input?.kind==='key'||nativeWheel&&command.input?.kind==='scroll')?await slowMark(this.timing,'input_wait document_guard',this.displayDocuments.guard(this.browser,tab)):undefined;
        const laneAt=timestamp();
        const deferred=await this.sampleLane(tab).run("input", async () => {
          if(timestamp()-laneAt>250)this.timing('input_wait sample_lane',laneAt);
          const dispatch = async (inputTimestamp, inputToken) => {
            await this.paymentActions.beforeInput(this.browser, tab, command);
            if (command.input.kind !== "scroll") await this.tabGroups?.openingInput?.(tab.target_id, Boolean(agentRequest));
            return this.popupEvidence.capture(this.browser, tab, historyKey ? null : popupActionId(command), beginDispatch => inputHostTab(this.browser, tab, command.input, { uploadRoots: command._upload_roots, signal, inputTimestamp, inputToken, inputGuard, documentCurrent, chromeFocused: () => Boolean(this.arbiter?.chromeFocus), slow: (name, operation) => slowMark(this.timing, `input_wait ${name}`, operation), onDispatch: () => { onDispatch(); return beginDispatch(); }, viewport:{css_width:this.pageSize(tab.tab_id).width,css_height:this.pageSize(tab.tab_id).height}, asyncScroll: ()=>mirrorWheelActive||viewerActive()&&(handoverOrdered||owned?.attested&&typeof owned.valid==='function'&&owned.valid()), isDocumentCurrent: ()=>this.browser===browserAtStart&&this.tabs.get(tab.tab_id)?.target_id===tab.target_id&&this.tabs.get(tab.tab_id)?.document_id===tab.document_id, onWheelError: error=>{const label=hostErrorLabel(error).replace(/^host_error /,'');lifecycleLog(`wheel_ack_error ${label}`);this.timing(`wheel_ack_error ${label}`,timestamp());}, nativeWheel, nativeClick, nativeKey, resolveMirror: input => this.mirror.resolveInput(tab,input,scope,signal), navigateHistory: (direction, context) => this.tabHistory.navigateHistory(tab.tab_id, direction, { ...context, deferred: this.webBotAuthRestoreUrls.has(tab.tab_id) }) }));
          };
          if (command.input.kind === 'upload') this.activeUploads.add(tab.tab_id);
          let result;
          try {
            result = await dispatch();
          } finally {
            if (command.input.kind === 'upload') {
              this.activeUploads.delete(tab.tab_id);
              this.scheduleUnwatchedCheck();
            }
          }
          if (command.input.kind === 'upload') uploadResult = result;
          if (historyKey && typeof result?.history_url === 'string' && result.history_url) historyUrl = result.history_url;
          if (historyKey) stillLoading = result?.still_loading === true;
          if (result?.context_menu && typeof result.context_menu === 'object') contextMenu = result.context_menu;
          if (result && Object.prototype.hasOwnProperty.call(result, 'mirror_focused')) {
            hasMirrorFocused = true;
            mirrorFocused = typeof result.mirror_focused === 'string' ? result.mirror_focused : null;
          }
          rememberSelection();
          return result;
        });
        // MP-08/MP-10 & Row 3060 part 2: wheel input is asynchronous and bounded
        // per tab; rejected acks are reported via onWheelError instead of swallowed.
        void deferred;
        if(dispatched)(nativeDisplay?.regionSource??this.compositors.get(tab.tab_id)?.source)?.wake?.();
        if(command._display_input===true&&['click','key','scroll'].includes(kind))this.timing(['native','uncertain'].includes(path)?`input_path ${path}`:`input_path cdp ${path}`,at);
        this.timing('cdp_input', at);
      }
      catch (error) {
        if (dispatched) markDispatched(error);
        // Late CDP acknowledgements and definitive text refusals leave nothing held; neither needs a browser reset.
        // A document that retired under the input (a popup redirecting, row 548) takes its pointer and key state with it: the
        // refusal never resets the browser, and input that had reached the old document releases the buttons on this Tab only.
        if (error?.code === "stale_document_reference") {
          if (dispatched) await this.releaseTabInput(tab).catch(() => {});
        } else if ((dispatched && !lateInputAck(error) && !(error instanceof TextInsertionRefused) && !(error instanceof HistoryNavigationRefused) || error?.code === "browser_action_cancelled") && this.isBrowserLive(browserAtStart)) {
          // Clear any dispatched key/button state before another actor can use
          // the browser. Recovery rotates generation; cancelled input never replays. A reset is a loss the
          // browser recovers from with its Tabs: only the owner's stop keeps it down.
          await this.resetBrowser(browserAtStart, `browser_reset after ${hostErrorLabel(error)}`);
        }
        throw error;
      }
      const post = timestamp();
      if(command.input.kind === 'scroll')this.scrolling.set(tab.tab_id,{document_id:tab.document_id,until:performance.now()+400});
      // MP-08/MP-10: a person's wheel cannot add, close or retarget a Tab; the state events and the next state read do.
      // A viewer's key is the same: no input-lane reconcile (the lane serializes the next key behind it).
      if (historyKey) this.header.invalidate(tab.tab_id);
      if (['scroll', 'key'].includes(command.input.kind) && command._display_input === true && !historyKey) return this.observe(this.tabState(), null, scope);
      // B3-perf: a hover move cannot open, close or retarget a Tab either (up to one per frame while the pointer moves).
      if (hoverMove(command)) return this.observe(this.tabState(), null, scope);
      // Mirror inputs on a Tab confirmed to be in front by the cached native active snapshot do not need
      // a synchronous all-tab reconcile blocking the input lane (target/frame events update state).
      const activeMirrorFront = !agentRequest && !uploadResult && typeof this.tabGroups?.cachedActive === 'function' && this.activeTarget === tab.target_id && this.tabGroups.cachedActive() === tab.target_id;
      if (command.input.kind === 'mirror' && activeMirrorFront) {
        if (selection && this.pendingActive === selection) this.pendingActive = null;
        const actionKind = command.input.action?.kind;
        const mirrorExtra = hasMirrorFocused ? { mirror_focused: mirrorFocused } : {};
        if (['key', 'text', 'composition', 'set', 'scroll', 'scroll_to', 'selection', 'move', 'leave', 'focus', 'blur'].includes(actionKind)) {
          return this.observe(hasMirrorFocused ? { ...this.tabState(), ...mirrorExtra } : this.tabState(), null, scope);
        }
        const timer = setTimeout(() => { void this.reconcile().catch(() => {}); }, 100);
        timer.unref?.();
        return this.observe({ ...this.tabState(), ...(contextMenu ? { context_menu: contextMenu } : {}), ...mirrorExtra }, null, scope);
      }
      // History navigation navigates in-place and commits asynchronously; return history_url immediately
      // so the viewer can reveal a warm BFCache iframe, and trigger a full metadata reconcile immediately on commit.
      if (historyKey && !agentRequest && !uploadResult) {
        const browser = this.browser;
        const generation = this.generation;
        const targetId = tab.target_id;
        const prevDoc = tab.document_id;
        const moveWatch = browser?.whenDocumentMoves?.(targetId, prevDoc);
        const timer = setTimeout(() => { void this.reconcile().catch(() => {}); }, 100);
        timer.unref?.();
        if (moveWatch) {
          const watchExpire = setTimeout(() => moveWatch.cancel(), 1500);
          watchExpire.unref?.();
          void moveWatch.promise.then(async () => {
            clearTimeout(watchExpire);
            clearTimeout(timer);
            if (this.browser !== browser || this.generation !== generation) return;
            const liveTab = this.tabs.get(tab.tab_id);
            if (!liveTab || liveTab.target_id !== targetId) return;
            // Use the verified display metadata path so document_id, url, title, and persistence stay consistent.
            // Never advance liveTab.document_id on lookup failure (doing so would suppress later title/URL/save repair).
            let synced = false;
            try {
              await this.displayTarget({ tab_id: tab.tab_id, generation });
              synced = true;
            } catch {
              await new Promise(resolve => setTimeout(resolve, 40));
              if (this.browser === browser && this.generation === generation && this.tabs.get(tab.tab_id)?.target_id === targetId) {
                try {
                  await this.displayTarget({ tab_id: tab.tab_id, generation });
                  synced = true;
                } catch { /* leave stored loader untouched for reconcile() */ }
              }
            }
            if (this.browser !== browser || this.generation !== generation) return;
            if (synced) {
              const activeId = [...this.tabs.values()].find(t => t.target_id === this.activeTarget)?.tab_id ?? null;
              this.header?.update?.([...this.tabs.values()], activeId, this.browser, this.tabGroups);
            }
            void this.reconcile().catch(() => {});
          }, () => { clearTimeout(watchExpire); });
        }
        return this.observe({ ...this.tabState(), ...(historyUrl ? { history_url: historyUrl } : {}), ...(stillLoading ? { still_loading: true } : {}) }, null, scope);
      }
      // A human mirror/display click without file upload does not block mirror2's echo drain behind a synchronous
      // Tab-list reconcile: target creation/destruction events and a short background reconcile update state_wait.
      if (command.input.kind === 'click' && command._display_input === true && !uploadResult) {
        const timer = setTimeout(() => { void this.reconcile().catch(() => {}); }, 25);
        timer.unref?.();
        return this.observe(this.tabState(), null, scope);
      }
      // The page acknowledged this input: a timeout of the observation that follows never makes it replayable.
      // A renderer that is busy cannot answer the observation either: the input was accepted, the last observed Tab state stands.
      // The observation is bounded too: it goes on in the background and a later state read has its result.
      const observation = this.reconcile().catch(error => { if (error?.code === 'browser_cdp_timeout') return null; throw markDispatched(error); });
      observation.catch(() => {});
      const result = this.observe(await withinMs(observation, POST_INPUT_OBSERVE_MS) ?? this.tabState(), null, scope);
      this.timing('input_post_reconcile', post);
      if (uploadResult) result.upload = { file_count: uploadResult.file_count, total_bytes: uploadResult.total_bytes };
      if (historyUrl && !agentRequest) result.history_url = historyUrl;
      if (contextMenu && !agentRequest) result.context_menu = contextMenu;
      if (hasMirrorFocused && !agentRequest) result.mirror_focused = mirrorFocused;
      return result;
    }
    if (command.op === "screenshot") {
      if (REGION_KEYS.some(key => command[key] !== undefined)) {
        if (!agentRequest) throw new UserDomainRefusal("not_granted");
        return this.observe(await regionScreenshot(this, tab, command), tab, scope);
      }
      // A frame laid out at the viewer's size (protocol 560/168) is the whole page; any other size is a crop of it.
      const hint=command._capture_viewport,scale=this.scales.get(tab.tab_id)??this.viewport().device_scale_factor,page=this.layouts.get(tab.tab_id)??geometry;
      const crop=hint&&(hint.width!==page.width*scale||hint.height!==page.height*scale);
      const frame = command._capture_protection===true||command._agent_input===true?(crop?await captureVisiblePage(this,tab,hint,scope):await this.screenshot(tab,null,true)):await this.displayScreenshot(tab);
      // MD-3: explicit binding is an internal display/MCP seam. Legacy 417
      // still emits its existing frame shape until the coordinator adapter lands.
      if (!command.focused_agent && !command.bound_frames) delete frame.document_id;
      return this.observe(frame, tab, scope);
    }
    throw new Error("MD-2: unsupported browser operation");
  }
  // VAUDIT S3: reveal and read in one call; the value goes to the kernel only.
  async captureSecret(params, { signal }) {
    await this.start({ signal });
    if (this.protection.unknown) throw new Error("MD-5: observation registry unavailable");
    const tab = await this.target(params);
    if (tab.document_id !== params.document_id) throw new UserDomainRefusal("stale_reference");
    await this.wakeTarget(tab.target_id);
    // Row 558: a QR capture is a picture (Page.captureScreenshot). A Tab behind the shown one renders only while it holds a background
    // lease, and the lease ends BACKGROUND_IDLE_MS after the agent's last call: without this the picture timed out and every retry failed.
    await this.holdBackground(tab).catch(() => {});
    return this.sampleLane(tab).run("input", () => this.browser.captureValue({ target_id: tab.target_id, document_id: tab.document_id,
      node_ref: params.node_ref, reveal_node_ref: params.reveal_node_ref ?? null, read: params.read ?? "node",
      expected_document_url: params.expected_document_url }, { signal }));
  }
  async playSound({ action, after, wait_ms, ...params } = {}, signal) {
    if (action === "wait") {
      await this.sound.signal.wait(Number.isSafeInteger(after) ? after : null, Math.min(Number(wait_ms) || 0, 10_000), signal);
      return this.sound.status();
    }
    if (action === "frames") return this.soundListener.next(Math.min(Number(wait_ms) || 0, 10_000), signal);
    if (!["play", "pause", "resume", "seek", "volume", "stop"].includes(action)) throw new BrowserActionError("invalid_request", "unknown sound action");
    return this.sound[action](params, signal);
  }
  // Every request but a parked state read or an unwatched park is a use: it wakes the shown Tab before it runs, and
  // the linger starts again when the last one ends.
  async handle(request, options) {
    const op = request.method === 'host.browser' ? request.params?.op : null;
    // Row 1484: long-polling viewer stream reads stay open for seconds while a viewer watches a Tab;
    // their stream entry already protects that Tab, so they must not hold `running > 0` and block
    // unrelated unwatched background Tabs from pausing media or freezing.
    const passiveStreamRead = op === 'mirror_next'
      || op === 'audio_next'
      || (op === 'screenshot' && typeof request.params?.display_subscription_id === 'string');
    const use = request.method !== 'health' && request.method !== 'host.downloads.wait' && request.method !== 'host.sound' && !passiveStreamRead && !(op === 'state_signal'
      || (op === 'state' && request.params?.state_wait === true)
      || (op === 'display_park' && request.params?.parked === true)
      || op === 'display_suspend'
      || op === 'unsubscribe'
      || op === 'mirror_close');
    if (!use) return this.handleNow(request, options);
    const tabId = ['host.browser', 'host.secret'].includes(request.method) && typeof request.params?.tab_id === 'string' ? request.params.tab_id : null;
    this.running++; this.stalls.begin();
    if (tabId && this.tabRunning) this.tabRunning.set(tabId, (this.tabRunning.get(tabId) ?? 0) + 1);
    try { await this.wakeShown(); return await this.handleNow(request, options); }
    finally {
      if (tabId && this.tabRunning) {
        const left = (this.tabRunning.get(tabId) ?? 1) - 1;
        if (left > 0) this.tabRunning.set(tabId, left); else this.tabRunning.delete(tabId);
      }
      this.running--; this.stalls.end(); this.usedAt = Date.now();
    }
  }
  async handleNow(request, { signal } = {}) {
    if (request.method === "host.downloads.wait") {
      const { session_id, after, wait_ms } = request.params;
      const cursor = this.downloadSignal.count;
      let downloads = this.downloads.completedFor(session_id);
      const revision = () => downloads.map(download => download.download_id).join(',');
      if (after === revision() && wait_ms > 0) {
        await this.downloadSignal.wait(cursor, wait_ms, signal);
        downloads = this.downloads.completedFor(session_id);
      }
      return { id: request.id, ok: true, result: { downloads, revision: revision() } };
    }
    if (request.method === "host.downloads.cleanup") {
      if (!this.browser) await this.downloads.close();
      else await this.downloads.cleanupSession(request.params.session_id);
      return { id: request.id, ok: true, result: {} };
    }
    const browserAtEntry = this.browser;
    try { assertNotCancelled(signal); } catch { return { id: request.id, ok: false, error: { code: "browser_action_cancelled", message: "MD-3: browser action cancelled" } }; }
    try {
      if (request.method === "health") return { id: request.id, ok: true, result: { state: "ready", process_id: process.pid, diagnostic_code: null } };
      if (request.method === "shutdown") return { id: request.id, ok: true, result: await this.stop() };
      if (request.method === "host.protect") return { id: request.id, ok: true, result: await this.protect(request.params) };
      // Row 1764: what an App plays. It uses no Tab, so it neither wakes the shown one nor waits for a page operation.
      if (request.method === "host.sound") return { id: request.id, ok: true, result: await this.playSound(request.params, signal) };
      if (request.method === "host.end_waits") {
        this.mirror.endWaits();
        return { id: request.id, ok: true, result: {} };
      }
      if (request.method === "host.revoke_subscriptions") {
        const owners = new Set(request.params.subscription_owners ?? []);
        for (const owner of owners) {
          for (const tabId of this.turnTabs.get(owner) ?? []) this.releaseTurnTab(owner, tabId);
          this.turnTabs.delete(owner);
        }
        for(const owner of owners){await this.nativeComputer.retire(owner);for(const observer of this.nativeAccessibility.observers.keys())if(observer.startsWith(owner+':'))this.nativeAccessibility.retire(observer);}
        return { id: request.id, ok: true, result: { revoked: true } };
      }
      if (request.method === "host.video_codecs") {
        await this.setH264(request.params.h264 === true);
        return { id: request.id, ok: true, result: { updated: true } };
      }
      if (request.method === "host.web_bot_auth_policy") {
        const params = request.params ?? {};
        this.browser?.webBotAuth?.applyProjectPolicy(params.projects, params.reset, params.revision ?? 0);
        if (!params.reset) {
          for (const [tabId, projectId] of this.webBotAuthProjects) {
            if (typeof projectId === "string" && params.projects.includes(projectId)) continue;
            this.webBotAuthProjects.delete(tabId);
            await this.resumeWebBotAuthRestore(tabId, { allowUnsigned: true });
          }
        }
        if (this.browser) await this.save();
        return { id: request.id, ok: true, result: { updated: true } };
      }
      if (request.method === "host.secret" && request.params.op === "capture") {
        return { id: request.id, ok: true, result: { value: await this.captureSecret(request.params, { signal }) } };
      }
      if (request.method === "host.secret" && request.params.op === "peek_password_save") {
        const tab = this.tabs.get(request.params.tab_id);
        if (!this.browser || request.params.generation !== this.generation || !tab) {
          return { id: request.id, ok: true, result: { found: false } };
        }
        const entry = this.browser.passwordCapture?.peek(request.params.dialog_id, tab.target_id);
        if (!entry) return { id: request.id, ok: true, result: { found: false } };
        return {
          id: request.id,
          ok: true,
          result: {
            found: true,
            dialog_id: entry.dialog_id,
            target_id: entry.target_id,
            origin: entry.origin,
            username: entry.username,
            password: entry.password,
            default_prompt: entry.default_prompt,
          },
        };
      }
      if (request.method === "host.secret" && request.params.op === "discard_password_save") {
        const tab = this.tabs.get(request.params.tab_id);
        if (this.browser && request.params.generation === this.generation && tab) {
          this.browser.passwordCapture?.discard(request.params.dialog_id);
        }
        this.stateSignal.notify();
        return { id: request.id, ok: true, result: this.tabState() };
      }
      if (request.method === "host.secret") {
        const { _web_bot_auth: webBotAuth, ...params } = request.params ?? {};
        // MP-08 / MP-10 / MP-11: this internal owner-only flag does not
        // loosen ordinary Vault secret insertion into password fields.
        const codeInput = params.mask_code_input === true;
        const factorInput = params.vault_factor_input === true;
        const usernameTarget = params.username_target === true || params.action?.username_target === true;
        if (codeInput && (!String(params.observed_by ?? "").startsWith("terminal:") ||
            params.action?.kind !== "fill" || typeof params.action?.expected_document_url !== "string")) {
          throw new UserDomainRefusal("not_granted");
        }
        if (factorInput && (request.params.action?.kind !== "fill" || typeof request.params.action?.expected_document_url !== "string")) {
          throw new UserDomainRefusal("not_granted");
        }
        if (usernameTarget && (params.action?.kind !== "fill" || typeof params.action?.expected_document_url !== "string")) {
          throw new UserDomainRefusal("not_granted");
        }
        await this.start({ signal });
        if (this.protection.unknown) throw new Error("MD-5: observation registry unavailable");
        const tab = await this.target(params);
        if (tab.document_id !== params.document_id) throw new UserDomainRefusal("stale_reference");
        await this.wakeTarget(tab.target_id);
        if (webBotAuth !== undefined) {
          await this.browser.configureWebBotAuth(params.tab_id, webBotAuth, tab.target_id);
          if (disablesWebBotAuth(webBotAuth)) this.webBotAuthProjects.delete(params.tab_id);
          else if (this.browser.webBotAuth?.byTab.has(params.tab_id)) this.webBotAuthProjects.set(params.tab_id, webBotAuth.project_id);
          await this.resumeWebBotAuthRestore(params.tab_id, { allowUnsigned: disablesWebBotAuth(webBotAuth) });
        }
        if (params._vault_payment) this.paymentActions.register(tab, params._vault_payment);
        const action = { ...params.action, mask_code_input: codeInput, vault_factor_input: factorInput, plain_target: params.plain_target === true, username_target: usernameTarget };
        if (action.kind === "fill") {
          this.secretFilledDocs.set(tab.tab_id, tab.document_id);
          this.formDrafts.delete(tab.tab_id);
        }
        const performed = await this.sampleLane(tab).run("input", () => this.browser.performAction({ target_id: tab.target_id, document_id: tab.document_id,
          node_ref: params.node_ref, action, timeout_ms: 10_000 }, { signal }));
        await this.save();
        return { id: request.id, ok: true, result: { inserted: true, ...(performed?.submitted ? { submitted: performed.submitted } : {}) } };
      }
      if (request.method === "host.computer") {
        const observer=(request.params._subscription_owner ? request.params._subscription_owner+':' : '')+(request.params.observed_by??'terminal');
        await admitComputerMutation(this, request.params);
        const nativeParams={...request.params,observed_by:observer};
        if (request.params.op === 'display_subscribe') {
          if(!featureOn('CHARIOX_KERNEL_BROWSER_DISPLAY'))throw new Error('MP-08: display disabled');
          const result = await this.desktopDisplay.subscribe(this.admittedOffer(nativeParams),request.params.observed_by??'terminal');
          await this.wakeForViewer(this.activeTarget);
          return {id:request.id,ok:true,result};
        }
        if (['installed_applications','launch_application'].includes(request.params.op)) {
          const binding=this.chromium.desktop?.binding();
          if(!binding || request.params.surface_id!==binding.surface_id || request.params.generation!==binding.generation)throw new Error('MP-11: stale installed application surface');
          if(request.params.op==='installed_applications')return {id:request.id,ok:true,result:{surface_id:binding.surface_id,generation:binding.generation,...await this.chromium.desktop.installedApplications({signal})}};
          const launched=await this.chromium.desktop.launchApplication(request.params.application_id,{signal,observe:()=>this.nativeAccessibility.snapshot(observer,this.protection,{signal})});
          this.onNativeInput();
          return {id:request.id,ok:true,result:launched};
        }
        if (request.params.op === 'snapshot') {
          const binding=this.chromium.desktop?.binding();
          if(!binding || request.params.surface_id!==binding.surface_id || request.params.generation!==binding.generation)throw new Error('MP-11: stale native snapshot surface');
          return {id:request.id,ok:true,result:await this.nativeAccessibility.snapshot(observer,this.protection,{signal})};
        }
        if (request.params.op === 'target_action') {
          const binding=this.chromium.desktop?.binding();
          if(!binding || request.params.surface_id!==binding.surface_id || request.params.generation!==binding.generation)throw new Error('MP-11: stale native target surface');
          return {id:request.id,ok:true,result:await this.nativeAccessibility.action(observer,request.params,this.protection,{signal})};
        }
        if (request.params.op === 'start') {
          if(!this.chromium.desktop || this.chromium.environment?.CHARIOX_KERNEL_BROWSER_HEADLESS==='1')throw new Error('MP-08: owned Computer desktop requires headed Linux');
          await this.start({ signal });
          return { id: request.id, ok: true, result: await this.nativeComputer.request({op:'state'}, this.protection, {signal}) };
        }
        const at=timestamp();
        const result=await this.nativeComputer.request(nativeParams, this.protection, {signal});
        // Fixed labels only: operation and input kind, never input values.
        if(request.params.op==='input')this.timing('computer_input '+(/^[a-z_]{1,16}$/.test(request.params.input?.kind)?request.params.input.kind:'other'),at);
        return { id: request.id, ok: true, result };
      }
      if (request.method === 'host.browser.retire_input') {
        // Retirements arrive from concurrent takeovers: an older ownership change of a tab must not retire that tab's newer owner's input.
        const {tab_id,except,epoch}=request.params;
        if(!(epoch<(this.retiredEpochs.get(tab_id)??0))){this.retiredEpochs.set(tab_id,epoch);this.busyInputs.retire((key, command) => command.tab_id === tab_id && key !== except)}
        return {id:request.id,ok:true,result:{retired:true}};
      }
      if (request.method === 'host.browser.retire_observer') {
        this.busyInputs.retire(key => key === request.params.observer);
        this.cardReferences.delete(request.params.observer);
        for (const [id, anchor] of this.cardAnchors) if (anchor.scope === request.params.observer) forgetCardAnchor(this, id);
        return {id:request.id,ok:true,result:{retired:true}};
      }
      if (request.method === 'host.computer.retire') {
        this.busyInputs.retire(key => key === request.params.observer);
        await this.desktopDisplay.retire(request.params.observer);
        await this.nativeComputer.retire(request.params.observer);
        this.nativeAccessibility.retire(request.params.observer);
        return {id:request.id,ok:true,result:{retired:true}};
      }
      if (request.method === "host.computer.reset") {
        await this.nativeComputer.reset();
        return { id: request.id, ok: true, result: { released: true } };
      }
      // Protocol 556: the kernel parks here, outside its protection barrier, until a state read could differ.
      if (request.method === "host.browser" && request.params?.op === "state_signal") {
        const {after, wait_ms} = request.params;
        const parked = await this.stateSignal.wait(Number.isSafeInteger(after) ? after : null, Math.min(Number(wait_ms) || 0, 10_000), signal);
        return { id: request.id, ok: true, result: { signal: parked } };
      }
      // Row 1363: the screen locks. This waits for no browser operation and no barrier.
      if (request.method === "host.browser" && request.params?.op === "films_hide")
        return { id: request.id, ok: true, result: await hideFilms(this) };
      // Row 1347: remote browser audio pull/teardown stay outside input and Vault protection barriers.
      if (request.method === "host.browser" && request.params?.op === "audio_next") {
        const result = await this.audio.next(request.params, signal);
        return { id: request.id, ok: true, result };
      }
      if (request.method === "host.browser" && request.params?.op === "audio_unsubscribe") {
        const { unsubscribed, tab_id } = await this.audio.unsubscribe(request.params?.subscription_id);
        if (tab_id) { this.releaseViewerBackgroundHold(tab_id); this.noteTabUnwatched(tab_id); }
        return { id: request.id, ok: true, result: { unsubscribed } };
      }
      if (request.method === "host.browser") {
        if(this.nativeComputer.held.size && ['input','open','close','navigate','resize'].includes(request.params.op))throw new Error('MP-11: native keys held; release desktop input first');
        const at = timestamp();
        // MP-08/MP-11: the kernel's opener ledger names the agent Tabs ([{tab_id, label}]).
        const { _tab_groups: groups, _web_bot_auth: webBotAuth, ...params } = request.params ?? {};
        if (params._agent_input && params._agent_turn && !this.turnTabs.has(params._agent_turn)) {
          this.turnTabs.set(params._agent_turn, new Set());
        }
        if (webBotAuth !== undefined) {
          await this.start({ signal });
          if (params.op === "open") params.tab_id ??= `host-tab-${randomUUID()}`;
          if (typeof params.tab_id === "string") {
            const tab = this.tabs.get(params.tab_id);
            await this.browser.configureWebBotAuth(params.tab_id, webBotAuth, tab?.target_id);
            if (disablesWebBotAuth(webBotAuth)) this.webBotAuthProjects.delete(params.tab_id);
            else if (this.browser.webBotAuth?.byTab.has(params.tab_id)) this.webBotAuthProjects.set(params.tab_id, webBotAuth.project_id);
            if (params.op !== "navigate") {
              await this.resumeWebBotAuthRestore(params.tab_id, { allowUnsigned: disablesWebBotAuth(webBotAuth) });
            }
          }
        }
        let result;
        try { result = await this.request(params, { signal }); }
        // A person's keys and wheel never wake a state read; Tab changes and an agent acting do.
        finally { if (['open', 'close', 'navigate', 'stop'].includes(params.op) || params.op === 'input' && (params._agent_input || params.focused_agent)) this.stateSignal.notify(); }
        if (Array.isArray(groups)) void this.syncTabGroups(groups).catch(() => {});
        this.timing(request.params.op === 'input' ? 'host_input' : 'host_capture_or_control', at);
        if (TIMED_OPS.has(request.params.op)) this.timing(`host_op ${request.params.op}${typeof request.params.tab_id === 'string' && request.params.op === 'state' ? ' tab' : ''}`, at);
        else if (timestamp() - at > SLOW_OP_MS && /^[a-z_]{1,32}$/.test(request.params.op)) this.timing(`host_op_slow ${request.params.op}`, at);
        // Structured controller observations scrub before compaction; metadata
        // and other host replies receive the same protection at this boundary.
        if (request.params?.op === "snapshot") {
          return { id: request.id, ok: true, result: { ...result, snapshot: redactSnapshot(result.snapshot, this.protection.values) } };
        }
        if (Array.isArray(result?.tabs) && Number.isSafeInteger(result.generation)
            || ["pointer_cursor", "resize"].includes(request.params?.op)) {
          return { id: request.id, ok: true, result: redactBrowserState(result, this.protection.values) };
        }
        // Card regions contain only the fixed protocol, observed origin and
        // verification receipt. None of these fields are page text.
        if (request.params?.op === 'popup_region') return { id: request.id, ok: true, result };
        if (!["screenshot", "mirror_next", "display_subscribe", "display_input_target", "audio_subscribe", "audio_set_speaker", "audio_next", "audio_unsubscribe"].includes(request.params?.op)) {
          return { id: request.id, ok: true, result: redactObservation(result, this.protection.values) };
        }
        return { id: request.id, ok: true, result };
      }
      throw new Error("MD-2: unsupported host method");
    } catch (error) {
      const browserStillLive = browserAtEntry ? this.isBrowserLive(browserAtEntry) : this.hasLiveKeychainConnection();
      const targetId = typeof request.params?.tab_id === "string" ? this.tabs.get(request.params.tab_id)?.target_id ?? null : null;
      // Row 2647: on macOS, a waiting SecurityAgent Keychain window blocks Chrome's CDP replies while Chrome stays alive.
      // Report the real cause with the machine's name without killing Chrome so the browser continues once answered.
      const effectiveError = await this.classifyKeychainWaiting(error, browserStillLive, {
        targetId,
        requireCookieBlock: Boolean(browserAtEntry && this.isBrowserLive(browserAtEntry)),
      });
      // MP-11: only fixed error classes/codes and public source positions.
      this.timing(effectiveError?.capabilityRefusal??hostErrorLabel(effectiveError),timestamp());
      if (effectiveError instanceof UserDomainRefusal || effectiveError instanceof CaptureRefusal) return {id:request.id,ok:false,error:{code:effectiveError.code,message:effectiveError.message}};
      if (effectiveError?.code === "browser_macos_keychain_waiting") {
        return { id: request.id, ok: false, error: { code: "browser_macos_keychain_waiting", message: macosKeychainWaitingMessage(this.machineName()) } };
      }
      if (browserAtEntry && this.recovery?.enabled && (browserAtEntry !== this.browser || browserAtEntry.connection?.isOpen?.() === false)) {
        const exitInfo = browserAtEntry.exitInfo ?? await this.chromium?.awaitExitInfo?.(250, browserAtEntry.connection) ?? this.browserExitInfo(browserAtEntry);
        return { id: request.id, ok: false, error: { code: 'browser_unavailable', message: this.browserLostMessage('MP-08: browser disconnected; interrupted action was not replayed', exitInfo) } };
      }
      if (effectiveError instanceof AgentToolRefusal || effectiveError instanceof ResizeRefusal) return {id:request.id,ok:false,error:{code:effectiveError.code,message:effectiveError.message}};
      const uploadFailure = request.params?.input?.kind === 'upload' ? publicUploadFailure(effectiveError) : null;
      if (uploadFailure) return { id: request.id, ok: false, error: uploadFailure };
      const captureFailure = request.method === 'host.secret' && request.params?.op === 'capture' ? publicBrowserCaptureFailure(effectiveError) : null;
      if (captureFailure) return { id: request.id, ok: false, error: captureFailure };
      if (isTrustedStaleReferenceError(effectiveError)) return {id:request.id,ok:false,error:{code:"user_domain_stale_reference",message:"User-domain request refused"}};
      // A cancelled request that may have dispatched input stops the browser (no held keys/buttons). A
      // cancelled non-input request (a viewer's credit on a huge page, a Settings site list) must not stop every Tab (MP-08/MP-10).
      if (effectiveError?.code === "browser_action_cancelled" && !["host.computer", "host.sound"].includes(request.method) && !request.params?.display_subscription_id
        && this.browser === browserAtEntry && !(request.method === "host.browser" && NON_INPUT_OPS.has(request.params?.op))) { await this.resetBrowser(browserAtEntry, 'browser_reset after cancelled request'); }
      if (["browser_unavailable", "sound_file_missing"].includes(effectiveError?.code)) {
        return { id: request.id, ok: false, error: { code: effectiveError.code, message: effectiveError.message } };
      }
      if (effectiveError?.code === "browser_dialog_invalid") return { id: request.id, ok: false, error: {
        code: "browser_dialog_invalid", message: "Browser dialog answer is invalid or no longer pending; read the current browser state." } };
      return { id: request.id, ok: false, error: { code: effectiveError?.code === "browser_action_cancelled" ? "browser_action_cancelled" : "kernel_browser_failed", message: effectiveError instanceof MirrorInputEpochRefusal ? "MP-11: stale mirror input epoch" : effectiveError instanceof PointerOutsideViewport ? effectiveError.message : hostFailureMessage(effectiveError) } }; }
  }
}

if (process.argv[2] === "stdio" && process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  const host = new KernelBrowserHost(process.argv[3], { appStorageRoot: process.argv[4] });
  host.warmNativeCodec();
  let closing = false;
  const stop = async () => { if (closing) return; closing = true; await host.stop(); process.exit(0); };
  process.on("SIGTERM", stop);
  process.on("SIGINT", stop);
  await new BrowserControllerStdioServer(timedHostRequests(host, request => scheduleHostRequest(request, host.browser, host.viewport(), Boolean(host.chromium.desktop?.binding?.())))).run().finally(() => host.stop());
  // The kernel waits for this process after "shutdown": a leftover helper handle must not keep it alive.
  process.exit(0);
}
