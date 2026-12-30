// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Cards and menus the first paint does not need: an agent's interaction cards, offer notices, notice rows, the Desk overview and a
// window's tab arrangement, the Rooms overview, the shortcut help, the carried agent's pane, the `$` skill list, the Prompt bar's collapsed
// configuration menu, an agent's refused-setting and failed-request notices load on demand, so their code is not in the initial bundle.
import type { AgentRef, PromptService } from "@chariox/terminal-domain"
import { memo, useEffect, useSyncExternalStore, type ComponentProps, type ReactNode } from "react"
import { loadCarriedPane } from "./carry-layer.js"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { withWindowDecoders } from "./data/window-decoders.js"
import { deferredChunk, useDeferredChunk, waitForForegroundChunks } from "./deferred-chunk.js"
import { loadMarkdownLibrary } from "./markdown-library-chunk.js"
import { loadNotificationCenter } from "./notification-center/notification-center-chunk.js"
import { loadNotificationBanners } from "./use-notification-banners.js"
import { loadFilesBrowser } from "./programs/files/files-browser-view.js"
import { loadNewRoomDialog } from "./new-room-dialog.js"
import { Overlay } from "./overlay.js"
import { loadPhoneModelSheet } from "./phone-model-sheet-lazy.js"
import { loadScreenshotCapture } from "../platform/prompt-capture.js"

/**
 * A surface the person opens (an overview, a popover) whose code loads on its first open: nothing while it loads; when the download
 * failed, its place says so and offers a reload while the workspace around it stays (a lazy() rejection would unmount the shell),
 * and the next open asks again.
 */
export function openedSurface<M extends object, P extends object>(scope: string, importChunk: () => Promise<M>, draw: (module: M, props: P) => ReactNode, failed: (props: P) => ReactNode, pending: (props: P) => ReactNode = () => null, wrap?: (loading: Promise<M>) => Promise<M>) {
  const chunk = deferredChunk(scope, importChunk, wrap)
  const Surface = memo(function Surface(props: P) {
    const state = useDeferredChunk(chunk)
    return state === "loading" ? pending(props) : state === "failed" ? failed(props) : draw(state, props)
  })
  return { Surface, load: chunk.load }
}

/** While a popover's code loads it is not drawn yet, but Esc and a click elsewhere already close it (so it never opens after them). */
export const DismissWhileLoading = memo(function DismissWhileLoading({ anchor, onClose }: { readonly anchor: HTMLElement | null; readonly onClose: () => void }) {
  useEffect(() => {
    const doc = anchor?.ownerDocument
    if (!doc) return
    const key = (event: KeyboardEvent) => { if (event.key === "Escape") onClose() }
    const down = (event: PointerEvent) => { if (!anchor.contains(event.target as Node)) onClose() }
    doc.addEventListener("keydown", key); doc.addEventListener("pointerdown", down, { capture: true, passive: true })
    return () => { doc.removeEventListener("keydown", key); doc.removeEventListener("pointerdown", down, true) }
  }, [anchor, onClose])
  return null
})

const failedOverlay = (label: string, close: () => void) =>
  <Overlay label={label} className="overview-sheet" onClose={close}><ChunkLoadFailed message={`${label} did not load.`} autoFocus /></Overlay>

type NewRoomSettingsProps = ComponentProps<typeof import("./new-room-prompt-settings.js")["NewRoomPromptSettings"]>
// While its code loads, the line holds its own row (same class, so the phone hides it too): the Prompt box above it does not move when it arrives.
const newRoomSettings = openedSurface("new-room-settings.load", () => import("./new-room-prompt-settings.js"), (module, props: NewRoomSettingsProps) => <module.NewRoomPromptSettings {...props} />, () => <ChunkLoadFailed message="Room settings did not load." />, () => <span className="prompt-settings prompt-settings-new-room" aria-hidden="true" />)
export const NewRoomPromptSettings = newRoomSettings.Surface

type DictationMenuProps = ComponentProps<typeof import("./dictation-model-menu.js")["DictationModelMenu"]>
type DictationBannerProps = ComponentProps<typeof import("./dictation-model-menu.js")["DictationBanner"]>
type DictationWaveformProps = ComponentProps<typeof import("./dictation-model-menu.js")["DictationWaveform"]>
const loadDictationUi = () => import("./dictation-model-menu.js")
const dictationMenu = openedSurface("dictation-menu.load", loadDictationUi, (module, props: DictationMenuProps) => <module.DictationModelMenu {...props} />, props => failedOverlay("Dictation", props.close), props => <DismissWhileLoading anchor={props.trigger} onClose={props.close} />)
export const DictationModelMenu = dictationMenu.Surface
const dictationBanner = openedSurface("dictation-banner.load", loadDictationUi, (module, props: DictationBannerProps) => <module.DictationBanner {...props} />, () => null)
export const DictationBanner = dictationBanner.Surface
const dictationWaveform = openedSurface("dictation-waveform.load", loadDictationUi, (module, props: DictationWaveformProps) => <module.DictationWaveform {...props} />, () => null)
export const DictationWaveform = dictationWaveform.Surface

type PaneFindProps = ComponentProps<typeof import("./pane-find.js")["PaneFind"]>
const paneFind = openedSurface("pane-find.load", () => import("./pane-find.js"), (module, props: PaneFindProps) => <module.PaneFind {...props} />, props => failedOverlay("Find in transcript", props.close))
export const PaneFind = paneFind.Surface

type DeskOverviewProps = ComponentProps<typeof import("./desk-overview.js")["DeskOverview"]>
type RoomWindowsProps = ComponentProps<typeof import("./room-windows.js")["RoomWindows"]>
type WorkflowWindowsProps = ComponentProps<typeof import("./workflows/workflow-windows.js")["WorkflowWindows"]>
type ShortcutHelpProps = ComponentProps<typeof import("./shortcut-help.js")["ShortcutHelp"]>
type TabArrangementProps = ComponentProps<typeof import("./tab-arrangement-popover.js")["TabArrangementPopover"]>
const deskOverview = openedSurface("desk-overview.load", () => import("./desk-overview.js"), (module, props: DeskOverviewProps) => <module.DeskOverview {...props} />, props => failedOverlay("Desks", props.onClose))
const roomWindows = openedSurface("room-windows.load", () => import("./room-windows.js"), (module, props: RoomWindowsProps) => <module.RoomWindows {...props} />, props => failedOverlay("Rooms", props.close))
const workflowWindows = openedSurface("workflow-windows.load", () => import("./workflows/workflow-windows.js"), (module, props: WorkflowWindowsProps) => <module.WorkflowWindows {...props} />, props => failedOverlay("Workflows", props.close))
const shortcutHelp = openedSurface("shortcut-help.load", () => import("./shortcut-help.js"), (module, props: ShortcutHelpProps) => <module.ShortcutHelp {...props} />, props => failedOverlay("Keyboard shortcuts", props.onClose))
const tabArrangement = openedSurface("tab-arrangement.load", () => import("./tab-arrangement-popover.js"), (module, props: TabArrangementProps) => <module.TabArrangementPopover {...props} />, props => failedOverlay("Arrange tabs", props.onClose), props => <DismissWhileLoading anchor={props.anchor} onClose={props.onClose} />)
export const DeskOverview = deskOverview.Surface
export const RoomWindows = roomWindows.Surface
export const WorkflowWindows = workflowWindows.Surface
export const loadRoomWindows = roomWindows.load
export const loadWorkflowWindows = workflowWindows.load
export const ShortcutHelp = shortcutHelp.Surface
export const TabArrangementPopover = tabArrangement.Surface

type AppsLauncherProps = ComponentProps<typeof import("./apps-launcher.js")["AppsLauncher"]>
type RoomWindowProps = ComponentProps<typeof import("./room-window.js")["RoomWindow"]>
type RoomWorkProps = ComponentProps<typeof import("./room-work.js")["RoomWork"]>
type RoomExtensionsProps = ComponentProps<typeof import("./room-extensions.js")["RoomExtensions"]>
type FilesRoomViewProps = ComponentProps<typeof import("./programs/files/files-room-view.js")["FilesRoomView"]>
type SlicesWindowProps = ComponentProps<typeof import("./programs/slices-window.js")["SlicesWindow"]>
const appsLauncher = openedSurface("apps-launcher.load", () => import("./apps-launcher.js"), (module, props: AppsLauncherProps) => <module.AppsLauncher {...props} />, props => failedOverlay("Apps", () => props.onClose(null)))
const roomWindow = openedSurface("room-window.load", () => import("./room-window.js"), (module, props: RoomWindowProps) => <module.RoomWindow {...props} />, () => <ChunkLoadFailed message="Room did not load." />)
const roomWork = openedSurface("room-work.load", () => import("./room-work.js"), (module, props: RoomWorkProps) => <module.RoomWork {...props} />, () => null)
const roomExtensions = openedSurface("room-extensions.load", () => import("./room-extensions.js"), (module, props: RoomExtensionsProps) => <module.RoomExtensions {...props} />, () => <ChunkLoadFailed message="Extensions did not load." />)
const filesRoomView = openedSurface("files-room-view.load", () => import("./programs/files/files-room-view.js"), (module, props: FilesRoomViewProps) => <module.FilesRoomView {...props} />, () => <ChunkLoadFailed message="Files did not load." />)
const slicesWindow = openedSurface("slices.load", () => import("./programs/slices-window.js"), (module, props: SlicesWindowProps) => <module.SlicesWindow {...props} />, () => <ChunkLoadFailed message="Slices did not load." />)
export const AppsLauncher = appsLauncher.Surface
export const loadAppsLauncher = appsLauncher.load
export const RoomWindow = roomWindow.Surface
export const RoomWork = roomWork.Surface
export const RoomExtensions = roomExtensions.Surface
export const FilesRoomView = filesRoomView.Surface
export const SlicesWindowChunk = slicesWindow.Surface

type RoomAgentMenuProps = ComponentProps<typeof import("./room-agent-menu.js")["RoomAgentMenu"]>
type NotificationSourceMenuProps = Omit<ComponentProps<typeof import("./notification-source-menu.js")["NotificationSourceMenu"]>, "label"> & { readonly navigator: import("@chariox/terminal-domain").Navigator; readonly homeKernel: import("@chariox/terminal-domain").KernelId }
type SubstitutesDialogProps = ComponentProps<typeof import("./substitutes-dialog.js")["SubstitutesDialogContent"]>
const roomAgentMenu = openedSurface("room-agent-menu.load", () => import("./room-agent-menu.js"), (module, props: RoomAgentMenuProps) => <module.RoomAgentMenu {...props} />, () => null, props => <DismissWhileLoading anchor={props.anchor} onClose={props.onClose} />)
const promptNotificationSourceMenu = openedSurface("notification-source-menu.load", () => import("./notification-source-menu.js"), (module, { navigator, homeKernel, ...rest }: NotificationSourceMenuProps) => <module.NotificationSourceMenu {...rest} label={source => module.notificationSourcePlace(navigator, homeKernel, source)} />, () => null, props => <DismissWhileLoading anchor={props.anchor} onClose={props.close} />)
const substitutesDialog = openedSurface("substitutes-dialog.load", () => import("./substitutes-dialog.js"), (module, props: SubstitutesDialogProps) => <module.SubstitutesDialogContent {...props} />, props => failedOverlay("Fallback substitutes", props.onClose))
export const RoomAgentMenu = roomAgentMenu.Surface
export const PromptNotificationSourceMenu = promptNotificationSourceMenu.Surface
export const SubstitutesDialog = substitutesDialog.Surface

type SkillPickerMenuProps = ComponentProps<typeof import("./skill-picker-menu.js")["SkillPickerMenu"]>
// Typing `$` draws nothing until the list's code is in (the idle prefetch has it by then); keys already go through the picker.
const skillPickerMenu = openedSurface("skill-picker-menu.load", () => import("./skill-picker-menu.js"), (module, props: SkillPickerMenuProps) => <module.SkillPickerMenu {...props} />, () => <div className="skill-picker" data-skill-picker><ChunkLoadFailed message="Skills did not load." /></div>)
export const SkillPickerMenu = skillPickerMenu.Surface

type SettingRefusalNoticeProps = ComponentProps<typeof import("./setting-refusal.js")["SettingRefusalNotice"]>
// Like an agent's failed requests: nothing is drawn until the words' code is in, and the field already shows what the agent has.
const settingRefusalNotice = openedSurface("setting-refusal.load", () => import("./setting-refusal.js"), (module, props: SettingRefusalNoticeProps) => <module.SettingRefusalNotice {...props} />, () => null)
export const SettingRefusalNotice = settingRefusalNotice.Surface

type PromptOptionsMenuProps = ComponentProps<typeof import("./prompt-options-menu.js")["PromptOptionsMenu"]>
const promptOptionsMenu = openedSurface("prompt-options-menu.load", () => import("./prompt-options-menu.js"), (module, props: PromptOptionsMenuProps) => <module.PromptOptionsMenu {...props} />, props => failedOverlay("Prompt configuration", props.close), props => <DismissWhileLoading anchor={props.trigger} onClose={props.close} />)
export const PromptOptionsMenu = promptOptionsMenu.Surface

type UsageLimitStripeProps = ComponentProps<typeof import("./usage-limit-stripe.js")["UsageLimitStripe"]>
const usageLimitStripe = openedSurface("usage-limit-stripe.load", () => import("./usage-limit-stripe.js"), (module, props: UsageLimitStripeProps) => <module.UsageLimitStripe {...props} />, () => null)
export const UsageLimitStripe = usageLimitStripe.Surface

type InteractionCardsProps = ComponentProps<typeof import("./interaction-cards.js")["InteractionCards"]>
type OfferNoticesProps = ComponentProps<typeof import("./offer-notices.js")["OfferNotices"]>
type NoticeRowProps = ComponentProps<typeof import("./notification-center/notice-row.js")["NoticeRow"]>
type AgentTriggerMenuProps = ComponentProps<typeof import("./agent-trigger-menu.js")["AgentTriggerMenu"]>
type AddressVisitorsProps = ComponentProps<typeof import("./agent-trigger-menu.js")["AddressVisitors"]>
type AddressVisitorsMenuProps = ComponentProps<typeof import("./agent-trigger-menu.js")["AddressVisitorsMenu"]>
type RoomContentsFlyoutProps = ComponentProps<typeof import("./room-contents-flyout.js")["RoomContentsFlyout"]>
type ModelChooserProps = ComponentProps<typeof import("./model-chooser.js")["ModelChooser"]>
type VariantChooserProps = ComponentProps<typeof import("./variant-chooser.js")["VariantChooser"]>
type KernelChooserProps = ComponentProps<typeof import("./kernel-choices.js")["KernelChooser"]>
type OptionChooserProps = ComponentProps<typeof import("./option-chooser.js")["OptionChooser"]>
type OwnerViewIndicatorProps = ComponentProps<typeof import("./owner-view-indicator.js")["OwnerViewIndicator"]>

const interactionCards = openedSurface("interaction-cards.load", () => import("./interaction-cards.js"), (module, props: InteractionCardsProps) => <module.InteractionCards {...props} />, () => <ChunkLoadFailed message="Approval cards did not load." />)
const offerNotices = openedSurface("offer-notices.load", () => import("./offer-notices.js"), (module, props: OfferNoticesProps) => <module.OfferNotices {...props} />, () => null)
const noticeRow = openedSurface("notice-row.load", () => import("./notification-center/notice-row.js"), (module, props: NoticeRowProps) => <module.NoticeRow {...props} />, () => null)
const agentTriggerMenu = openedSurface("agent-trigger-menu.load", () => import("./agent-trigger-menu.js"), (module, props: AgentTriggerMenuProps) => <module.AgentTriggerMenu {...props} />, props => failedOverlay("Trigger", props.close), props => <DismissWhileLoading anchor={props.anchor} onClose={props.close} />)
const addressVisitors = openedSurface("address-visitors.load", () => import("./agent-trigger-menu.js"), (module, props: AddressVisitorsProps) => <module.AddressVisitors {...props} />, () => <ChunkLoadFailed message="Visitors did not load." />)
const addressVisitorsMenu = openedSurface("address-visitors-menu.load", () => import("./agent-trigger-menu.js"), (module, props: AddressVisitorsMenuProps) => <module.AddressVisitorsMenu {...props} />, props => failedOverlay("Visitors", props.close), props => <DismissWhileLoading anchor={props.anchor} onClose={props.close} />)
const roomContentsFlyout = openedSurface("room-contents-flyout.load", () => import("./room-contents-flyout.js"), (module, props: RoomContentsFlyoutProps) => <module.RoomContentsFlyout {...props} />, () => null, props => <DismissWhileLoading anchor={props.anchor} onClose={props.close} />)
const modelChooser = openedSurface("model-chooser.load", () => import("./model-chooser.js"), (module, props: ModelChooserProps) => <module.ModelChooser {...props} />, props => failedOverlay("Model", props.onClose), props => <DismissWhileLoading anchor={props.anchor} onClose={props.onClose} />)
const variantChooser = openedSurface("variant-chooser.load", () => import("./variant-chooser.js"), (module, props: VariantChooserProps) => <module.VariantChooser {...props} />, props => failedOverlay("Effort", props.onClose), props => <DismissWhileLoading anchor={props.anchor} onClose={props.onClose} />)
const kernelChooser = openedSurface("kernel-chooser.load", () => import("./kernel-choices.js"), (module, props: KernelChooserProps) => <module.KernelChooser {...props} />, props => failedOverlay("Machine", props.close), props => <DismissWhileLoading anchor={props.anchor} onClose={props.close} />)
const optionChooser = openedSurface("option-chooser.load", () => import("./option-chooser.js"), (module, props: OptionChooserProps) => <module.OptionChooser {...props} />, props => failedOverlay(props.label, props.onClose), props => <DismissWhileLoading anchor={props.anchor} onClose={props.onClose} />)
const ownerViewIndicator = openedSurface("owner-view-indicator.load", () => import("./owner-view-indicator.js"), (module, props: OwnerViewIndicatorProps) => <module.OwnerViewIndicator {...props} />, () => null)

type IncomingCallSurfaceProps = ComponentProps<typeof import("./programs/phone/incoming-call-surface.js")["IncomingCallSurface"]>
const incomingCallSurface = openedSurface("incoming-call-surface.load", () => import("./programs/phone/incoming-call-surface.js"), (module, props: IncomingCallSurfaceProps) => <module.IncomingCallSurface {...props} />, () => <ChunkLoadFailed message="The call screen did not load." />, undefined, withWindowDecoders)
export const IncomingCallSurface = incomingCallSurface.Surface
export const loadIncomingCallSurface = incomingCallSurface.load

type DeviceLockScreenProps = ComponentProps<typeof import("./lock-screen.js")["default"]>
const deviceLockScreen = openedSurface("lock-screen.load", () => import("./lock-screen.js"), (module, props: DeviceLockScreenProps) => <module.default {...props} />, () => <div className="device-lock-wait"><ChunkLoadFailed message="The lock screen did not load." /></div>, () => <div className="device-lock-wait" aria-hidden="true" />)
export const DeviceLockScreen = deviceLockScreen.Surface
export const loadDeviceLockScreen = deviceLockScreen.load

type DeviceTalkNoticeProps = ComponentProps<typeof import("./device-talk-notice.js")["DeviceTalkNotice"]>
const deviceTalkNotice = openedSurface("device-talk-notice.load", () => import("./device-talk-notice.js"), (module, props: DeviceTalkNoticeProps) => <module.DeviceTalkNotice {...props} />, () => null)
export const DeviceTalkNotice = deviceTalkNotice.Surface
export const loadDeviceTalkNotice = deviceTalkNotice.load

type PromptSoundProps = ComponentProps<typeof import("./prompt-sound.js")["default"]>
const promptSound = openedSurface("prompt-sound.load", () => import("./prompt-sound.js"), (module, props: PromptSoundProps) => <module.default {...props} />, () => null)
export const PromptSound = promptSound.Surface
export const loadPromptSound = promptSound.load

type PromptVoiceConversationProps = ComponentProps<typeof import("./prompt-voice-conversation.js")["default"]>
const promptVoiceConversation = openedSurface("prompt-voice-conversation.load", () => import("./prompt-voice-conversation.js"), (module, props: PromptVoiceConversationProps) => <module.default {...props} />, () => null)
export const PromptVoiceConversation = promptVoiceConversation.Surface
export const loadPromptVoiceConversation = promptVoiceConversation.load

type PhoneSimUnlockPromptProps = ComponentProps<typeof import("./sim-unlock-sheet.js")["default"]>
export const PhoneSimUnlockPrompt = openedSurface("sim-unlock-sheet.load", () => import("./sim-unlock-sheet.js"), (module, props: PhoneSimUnlockPromptProps) => <module.default {...props} />, props => failedOverlay("SIM unlock", props.onClose)).Surface
export const PhoneKeyboardHost = openedSurface("phone-keyboard.load", () => import("./phone-keyboard/keyboard-view.js"), (module, props: object) => <module.default {...props} />, () => null).Surface

export const InteractionCards = interactionCards.Surface
export const OfferNotices = offerNotices.Surface
export const NoticeRow = noticeRow.Surface
export const AgentTriggerMenu = agentTriggerMenu.Surface
export const AddressVisitors = addressVisitors.Surface
export const AddressVisitorsMenu = addressVisitorsMenu.Surface
export const RoomContentsFlyout = roomContentsFlyout.Surface
export const ModelChooser = modelChooser.Surface
export const VariantChooser = variantChooser.Surface
export const KernelChooser = kernelChooser.Surface
export const OptionChooser = optionChooser.Surface
export const LazyOwnerViewIndicator = ownerViewIndicator.Surface
export const loadOwnerViewIndicator = ownerViewIndicator.load

type PromptAttachmentTilesProps = ComponentProps<typeof import("./prompt-attachment-tiles-view.js")["PromptAttachmentTilesView"]>
type PromptWorkspaceEditorProps = ComponentProps<typeof import("./prompt-workspace-editor.js")["PromptWorkspaceEditor"]>
type ProviderUsageMenuProps = ComponentProps<typeof import("./provider-usage-menu.js")["ProviderUsageMenu"]>
type StopConfirmationDialogProps = ComponentProps<typeof import("./stop-confirmation-dialog.js")["StopConfirmationDialog"]>
type WindowCloseConfirmationProps = ComponentProps<typeof import("./window-close-confirmation.js")["WindowCloseConfirmation"]>
type FloatingUndoToastProps = ComponentProps<typeof import("./floating-undo-toast.js")["FloatingUndoToast"]>
type PromptPlusMenuProps = ComponentProps<typeof import("./prompt-plus-menu.js")["PromptPlusMenu"]>
const promptAttachmentTiles = openedSurface("prompt-attachment-tiles.load", () => import("./prompt-attachment-tiles-view.js"), (module, props: PromptAttachmentTilesProps) => <module.PromptAttachmentTilesView {...props} />, () => null)
const promptWorkspaceEditor = openedSurface("prompt-workspace-editor.load", () => import("./prompt-workspace-editor.js"), (module, props: PromptWorkspaceEditorProps) => <module.PromptWorkspaceEditor {...props} />, props => failedOverlay("Workspace", props.cancel))
const providerUsageMenu = openedSurface("provider-usage-menu.load", () => import("./provider-usage-menu.js"), (module, props: ProviderUsageMenuProps) => <module.ProviderUsageMenu {...props} />, props => failedOverlay(`${props.group.label} usage`, props.onClose), props => <DismissWhileLoading anchor={props.anchor} onClose={props.onClose} />)
const stopConfirmationDialog = openedSurface("stop-confirmation.load", () => import("./stop-confirmation-dialog.js"), (module, props: StopConfirmationDialogProps) => <module.StopConfirmationDialog {...props} />, props => failedOverlay("Stop agent", props.onCancel))
const windowCloseConfirmation = openedSurface("window-close-confirmation.load", () => import("./window-close-confirmation.js"), (module, props: WindowCloseConfirmationProps) => <module.WindowCloseConfirmation {...props} />, props => failedOverlay("Close window", props.onCancel))
const floatingUndoToast = openedSurface("floating-undo-toast.load", () => import("./floating-undo-toast.js"), (module, props: FloatingUndoToastProps) => <module.FloatingUndoToast {...props} />, () => null)
const promptPlusMenu = openedSurface("prompt-plus-menu.load", () => import("./prompt-plus-menu.js"), (module, props: PromptPlusMenuProps) => <module.PromptPlusMenu {...props} />, props => failedOverlay("Add to the prompt", props.onClose), props => <DismissWhileLoading anchor={props.anchor} onClose={props.onClose} />)
export const PromptAttachmentTiles = promptAttachmentTiles.Surface
export const PromptWorkspaceEditor = promptWorkspaceEditor.Surface
export const ProviderUsageMenu = providerUsageMenu.Surface
export const StopConfirmationDialog = stopConfirmationDialog.Surface
export const WindowCloseConfirmation = windowCloseConfirmation.Surface
export const LazyFloatingUndoToast = floatingUndoToast.Surface
export const PromptPlusMenu = promptPlusMenu.Surface

const roomSurfaceLoaders: readonly (() => Promise<unknown>)[] = [roomWindow.load, roomWork.load, interactionCards.load, offerNotices.load, usageLimitStripe.load, noticeRow.load, loadMarkdownLibrary, promptAttachmentTiles.load, promptWorkspaceEditor.load, stopConfirmationDialog.load, promptPlusMenu.load]
// Loaded in the very first background wave after first paint so call screen + hang-up, lock screen, Talk, and press-to-talk notices are ready before they are needed.
const priorityPrefetchLoaders: readonly (() => Promise<unknown>)[] = [incomingCallSurface.load, deviceLockScreen.load, promptVoiceConversation.load, promptSound.load, deviceTalkNotice.load]
// On wide screens (> 700 px), warm the four desktop shell overlays right after the urgent wave so opening any of them paints in one step (row 3094).
const wideOverlayPrefetchLoaders: readonly (() => Promise<unknown>)[] = [deskOverview.load, roomWindows.load, appsLauncher.load, loadNewRoomDialog]
const prefetchLoaders: readonly (() => Promise<unknown>)[] = [interactionCards.load, offerNotices.load, usageLimitStripe.load, noticeRow.load, loadNotificationCenter, loadNotificationBanners, agentTriggerMenu.load, roomContentsFlyout.load, modelChooser.load, variantChooser.load, kernelChooser.load, optionChooser.load, ownerViewIndicator.load, deskOverview.load, paneFind.load, dictationMenu.load, tabArrangement.load, roomWindows.load, roomWindow.load, workflowWindows.load, shortcutHelp.load, loadCarriedPane, appsLauncher.load, roomWork.load, roomExtensions.load, filesRoomView.load, loadFilesBrowser, loadNewRoomDialog, roomAgentMenu.load, promptNotificationSourceMenu.load, loadPhoneModelSheet, skillPickerMenu.load, settingRefusalNotice.load, promptOptionsMenu.load, loadMarkdownLibrary, promptAttachmentTiles.load, promptWorkspaceEditor.load, providerUsageMenu.load, stopConfirmationDialog.load, windowCloseConfirmation.load, floatingUndoToast.load, promptPlusMenu.load, loadScreenshotCapture]
let roomSurfacesPrefetched = false

/** Starts the Room stripe and markdown chunks immediately when a Room opens or warms, so stripes never pop in behind history waiting for browser idle. */
export function prefetchRoomSurfaces(): void {
  if (roomSurfacesPrefetched) return
  roomSurfacesPrefetched = true
  for (const load of roomSurfaceLoaders) void load().catch(() => null)
}

/** Starts priority voice/call/lock chunks first, then wide-screen shell overlays on > 700 px viewports, then every remaining lazy chunk once first paint is done, yielding while a user-opened surface is loading. */
export function prefetchLazySurfaces(schedule: (run: () => Promise<unknown>) => void = run => {
  const idle = (globalThis as { requestIdleCallback?: (callback: () => unknown, options?: { readonly timeout?: number }) => unknown }).requestIdleCallback
  if (idle) idle.call(globalThis, () => void run(), { timeout: 250 })
  else setTimeout(() => void run(), 0)
}): void {
  schedule(async () => {
    await waitForForegroundChunks()
    const out: unknown[] = [...await Promise.all(priorityPrefetchLoaders.map(f => f().catch(() => null)))]
    const wide = typeof globalThis.matchMedia === "function" ? globalThis.matchMedia("(min-width: 701px)").matches : (globalThis.innerWidth ?? 0) > 700
    if (wide) {
      await waitForForegroundChunks()
      out.push(...await Promise.all(wideOverlayPrefetchLoaders.map(f => f().catch(() => null))))
    }
    for (let i = 0; i < prefetchLoaders.length; i += 4) {
      await waitForForegroundChunks()
      out.push(...await Promise.all(prefetchLoaders.slice(i, i + 4).map(f => f().catch(() => null))))
    }
    return out
  })
}

const promptFailures = deferredChunk("prompt-failures.load", () => import("./prompt-failures.js"))
type PromptFailuresProps = { readonly prompts: PromptService; readonly agent: AgentRef }
const sameAgent = (a: AgentRef, b: AgentRef) => a.kernelId === b.kernelId && a.sessionId === b.sessionId && a.agentId === b.agentId

/** An agent's failed requests, said in its pane and logged: their code loads with this agent's first failure, and nothing is drawn until it is in. */
export const PromptFailures = memo(function PromptFailures(props: PromptFailuresProps) {
  const mode = useSyncExternalStore(
    props.prompts.failures.subscribe,
    () => {
      const failures = props.prompts.failures.get()
      let found: "none" | "other" | "send" = "none"
      for (let i = 0; i < failures.length; i++) {
        const failure = failures[i]!
        if (!sameAgent(failure.agent, props.agent)) continue
        if (failure.action === "send") return "send"
        found = "other"
      }
      return found
    },
  )
  return mode === "none" ? null : <LoadedPromptFailures {...props} sending={mode === "send"} />
})

function LoadedPromptFailures({ sending, ...props }: PromptFailuresProps & { readonly sending: boolean }) {
  const state = useDeferredChunk(promptFailures)
  return state === "loading" ? null : state === "failed" ? (sending ? <ChunkLoadFailed message="This prompt was not sent." /> : null) : <state.PromptFailures {...props} />
}

type LocalUiContinuityProps = ComponentProps<typeof import("./data/use-local-ui-continuity.js")["LocalUiContinuity"]>
const localUiContinuity = openedSurface("local-ui-continuity.load", () => import("./data/use-local-ui-continuity.js"), (module, props: LocalUiContinuityProps) => <module.LocalUiContinuity {...props} />, () => null)
/** Keeps the Desk and drafts on the page's own machine; a page without one never loads it. */
export const LocalUiContinuity = localUiContinuity.Surface

type AgentUsageMenuProps = ComponentProps<typeof import("./agent-usage-menu.js")["AgentUsageMenu"]>
type AccountMenuProps = ComponentProps<typeof import("./settings-account-menu.js")["AccountMenu"]>
type UninstallAppConfirmProps = ComponentProps<typeof import("./uninstall-app-confirm.js")["default"]>
type OwnerVoiceSettingsProps = ComponentProps<typeof import("./owner-voice-settings.js")["OwnerVoiceSettings"]>
type VoiceCallsSettingsProps = ComponentProps<typeof import("./voice-calls-settings.js")["VoiceCallsSettings"]>
const agentUsageMenu = openedSurface("agent-usage-menu.load", () => import("./agent-usage-menu.js"), (module, props: AgentUsageMenuProps) => <module.AgentUsageMenu {...props} />, props => failedOverlay("Usage", props.onClose), props => <DismissWhileLoading anchor={props.anchor} onClose={props.onClose} />)
const accountMenu = openedSurface("account-menu.load", () => import("./settings-account-menu.js"), (module, props: AccountMenuProps) => <module.AccountMenu {...props} />, props => failedOverlay("Account", props.onClose), props => <DismissWhileLoading anchor={props.trigger} onClose={props.onClose} />)
const uninstallAppConfirm = openedSurface("uninstall-app-confirm.load", () => import("./uninstall-app-confirm.js"), (module, props: UninstallAppConfirmProps) => <module.default {...props} />, props => failedOverlay("Uninstall", props.onClose))
const ownerVoiceSettings = openedSurface("owner-voice-settings.load", () => import("./owner-voice-settings.js"), (module, props: OwnerVoiceSettingsProps) => <module.OwnerVoiceSettings {...props} />, () => <ChunkLoadFailed message="Your voice settings did not load." />)
const voiceCallsSettings = openedSurface("voice-calls-settings.load", () => import("./voice-calls-settings.js"), (module, props: VoiceCallsSettingsProps) => <module.VoiceCallsSettings {...props} />, () => <ChunkLoadFailed message="Voice call settings did not load." />)
export const AgentUsageMenu = agentUsageMenu.Surface
export const AccountMenu = accountMenu.Surface
export const UninstallAppConfirm = uninstallAppConfirm.Surface
export const OwnerVoiceSettings = ownerVoiceSettings.Surface
export const VoiceCallsSettings = voiceCallsSettings.Surface
