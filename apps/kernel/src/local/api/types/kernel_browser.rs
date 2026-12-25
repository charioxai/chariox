//! MD-2: sessionless host browser protocol (legacy 417; display 419).
use super::*;

/// Row 1363: where the page's hole for a film lies: left, top, width and height in a page of `view` size.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelBrowserFilmSpot {
    pub place: [f64; 4],
    pub view: [f64; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum KernelBrowserCommand {
    /// A person's navigation or input originating in a Room.
    Room {
        session_id: String,
        command: Box<KernelBrowserCommand>,
    },
    DownloadsWait {
        session_id: String,
        #[serde(default)]
        after: String,
        wait_ms: u32,
    },
    RevealDownload {
        session_id: String,
        download_id: String,
    },

    /// Protocol 941: a person fills the focused page field by Vault handle.
    PasteSecret {
        credential_id: String,
        tab_id: String,
        generation: u64,
    },
    /// MP-08/MP-11 local500: human grants only the leased worker's observed desktop.
    GrantLeasedComputer {
        agent_id: String,
        target: KernelDesktopTarget,
    },
    RevokeLeasedComputer {
        agent_id: String,
    },
    Computer {
        command: KernelComputerCommand,
    },
    /// Row 548 (protocol 1015): restart the user's browser: its controller process stops and starts again, and the Tabs come
    /// back at their URLs with their opener links. Unlike `Stop` the browser is up again when this answers.
    Restart,
    /// Row 745 (protocol 1040): list sites with stored cookies in the owner's kernel browser (read-only; never launches a stopped browser or returns cookie values/names).
    SignedInSites,
    /// Row 745 (protocol 1040): clear cookies and origin storage for one site in the owner's kernel browser and return the remaining sites.
    SignOutSite {
        site: String,
    },
    /// Protocol 556: `State` that waits (<= 2000 ms) until the browser state differs from the one
    /// `after` names (the `revision` of the caller's last read; empty reads at once). Replaces a poll.
    StateWait {
        #[serde(default)]
        after: String,
        wait_ms: u32,
        /// Protocol 1012: the `favicon_hash` values whose PNG the viewer holds (<= 128); such an icon is named, not sent.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        known_favicons: Vec<String>,
        /// Row 871 (protocol 1040): when `Some(Person)`, returns only person-owned Tabs (`owner_room_id == null`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner_scope: Option<KernelBrowserOwnerScope>,
    },
    /// MP-08/MP-10: protocol 482 `wire: 2` selects the author-CSS snapshot
    /// plus delta mirror; absent keeps the 443 computed-style packets.
    MirrorSubscribe {
        tab_id: String,
        generation: u64,
        device_scale_factor: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wire: Option<u32>,
        /// Protocol 550/158: allow protected native video during mirror preparation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        navigation_preview: Option<bool>,
        /// MP-08/MP-10/MP-11: protocol 550 native document font proof.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        font_requirements: Option<bool>,
        /// MP-08/MP-10/MP-11: protocol 567/175 asks for the `fonts` op's `absent` list (needs `font_requirements`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        font_absent: Option<bool>,
        /// MP-08/MP-10: protocol 629 viewport-first snapshot: off-screen subtrees follow as continuations, their
        /// elements first travel as `deferred` records that keep the native box, and the header reports
        /// `snapshot_viewport_complete` (needs `wire: 2`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        viewport_first: Option<bool>,
        /// MP-08/MP-10: protocol 629: links the kernel saw visited from the page's origin travel with an empty
        /// `href`, which the viewer draws `:visited` (needs `wire: 2`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        visited_links: Option<bool>,
        /// MP-08/MP-10: protocol 1015: the viewer re-lays out its copy at a new page size itself, so a complete
        /// snapshot follows the size by an ordinary delta whose header carries `css_width`/`css_height` instead of a
        /// layout reset (needs `wire: 2`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layout_delta: Option<bool>,
        /// Protocol 1092: a changed list of children travels as the changed stretch: `children` holds the new ones and
        /// `splice` says what they replace in the parent's last list (needs `wire: 2`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        child_splice: Option<bool>,
        /// Protocol 560/168: the person's display in CSS px; the Tab lays out at this size.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layout_width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layout_height: Option<u32>,
        /// Protocol 1024: return the first (reset) packet inline on the subscribe reply as `initial_packet`
        /// when ready within the bounded subscribe wait, saving one WAN round trip (needs `wire: 2`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inline_initial_packet: Option<bool>,
        /// Protocol 1024: retained sheet digests passed with `inline_initial_packet` (<= 128, each 24 hex chars).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        known_sheets: Vec<String>,
        /// Protocol 1024: retained font digests passed with `inline_initial_packet` (<= 128, each 24 hex chars).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        known_fonts: Vec<String>,
    },
    /// MP-08/MP-10: protocol 482 `wait_ms` (<= 2000) makes a v2 credit a long
    /// poll answered by the next page change; credits apply in sequence.
    MirrorNext {
        subscription_id: String,
        generation: u64,
        after_sequence: u64,
        #[serde(default)]
        drift_nodes: Vec<String>,
        /// Protocol 550/158: immutable sheet digests
        /// the viewer retains for this subscription (<= 128, each 24 hex chars).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        known_sheets: Vec<String>,
        /// Protocol 1011: font digests (<= 128, each the first 24 hex chars of the
        /// resource id) the viewer keeps across documents; such a font is named, not sent.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        known_fonts: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wait_ms: Option<u32>,
        /// Protocol 501: the viewer lacks the packet after `after_sequence` (a reply
        /// lost with its socket, or a failed credit): the controller resends it from
        /// its history at once, ending earlier long polls.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resend: Option<bool>,
        /// End earlier long polls and drain freshly after acknowledged preview input.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        flush: Option<bool>,
    },
    MirrorClose {
        subscription_id: String,
        generation: u64,
    },
    MirrorInput {
        tab_id: String,
        generation: u64,
        document_id: String,
        subscription_id: String,
        sequence: u64,
        action: KernelBrowserMirrorAction,
    },
    DisplayCapture {
        tab_id: String,
        generation: u64,
    },
    DisplayTakeover {
        tab_id: String,
        generation: u64,
    },
    DisplayRelease {
        tab_id: String,
        generation: u64,
    },
    DisplayActors,
    DisplaySubscribe {
        tab_id: String,
        generation: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<KernelBrowserDisplayTarget>,
        codecs: Vec<String>,
        bitrate: u32,
        device_scale_factor: u32,
        /// MP-08/MP-10 allocated 540 (PERF_AUDIT 4.2.3): the viewer holds frames pushed before its
        /// relay registration response; the push pump grants the first frame at registration.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        initial_push: bool,
        /// MP-08/MP-10/MP-11 allocated 720 (P1): one page display for the Tab's life. Its source and lease
        /// follow each committed document of the Tab; the viewer parks it while the DOM mirror paints.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        tab_display: bool,
        /// MP-08/MP-11 allocated 1015 (row 341): the viewer accepts a region display's exact still at its own
        /// `device_scale_factor` when that is above the page's; the whole-page video at rest is then sharp at DPR2.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        viewer_density_stills: bool,
        /// Row 487 (local 1015): a default visible-page crop keeps this subscription across a resize of the
        /// Browser window; the kernel re-admits the same Tab on the new window and its frames name the new window epoch
        /// (`binding_sequence`) that input must use. The reply echoes it when accepted.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        resize_rebind: bool,
        /// Row 871 (local 1041): whether this Browser view currently has focus, used only when CPU-bound to keep
        /// the focused view at full rate while other watched views lower fps.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focused: Option<bool>,
    },
    DisplayNext {
        subscription_id: String,
        generation: u64,
        after_sequence: u64,
    },
    /// MP-08/MP-10/MP-11: protocol 525. A resume hint does not carry authority;
    /// current terminal/source admission is repeated before a fresh stream ID.
    DisplaySuspend {
        subscription_id: String,
        generation: u64,
    },
    DisplayResume {
        subscription_id: String,
        generation: u64,
    },
    /// MP-08/MP-10 allocated 720 (P1): park (no frames, no readback) or unpark a Tab display; the Tab's
    /// next commit unparks it in the kernel.
    DisplayPark {
        subscription_id: String,
        generation: u64,
        parked: bool,
    },
    /// Row 1363: on this device's own screen, put a page region's film below the page's hole at `spot` (or move it);
    /// without `spot` the page takes its pictures back. Answers `{film, refused?}`; a refusal changes nothing.
    DisplayFilm {
        subscription_id: String,
        generation: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        spot: Option<KernelBrowserFilmSpot>,
    },
    /// Row 871 (local 1041): update whether a watched Browser display's view is focused for CPU-bound fallback.
    DisplayFocus {
        subscription_id: String,
        generation: u64,
        focused: bool,
    },
    /// MP-08/MP-10: protocol 491 pushed display. Acknowledges the newest
    /// presented sequence on a relay display subscription (the first ack
    /// starts the kernel push pump); `lost` requests an independent frame.
    DisplayAck {
        subscription_id: String,
        generation: u64,
        sequence: u64,
        lost: bool,
        /// MP-08/MP-10/MP-11: protocol 536 receiver hold time, excluded from
        /// the pump's wire RTT. Absent keeps legacy gate semantics.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        held_ms: Option<u32>,
        /// Allocated 919: nobody watches this display. The pump stops capturing and sends nothing, not even a
        /// reprobe, while the acknowledgement renews the delivery lease; only an acknowledgement that asks for
        /// an independent frame (`lost`) resumes it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        paused: bool,
    },
    DisplayInput {
        tab_id: String,
        generation: u64,
        document_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sequence: Option<u64>,
        input: KernelBrowserInput,
    },
    Start,
    State,
    Stop,
    Open {
        url: String,
        /// Protocol 1024: optional inline Mirror2 subscription options so a foreground new tab
        /// returns its subscription and initial packet in the same round trip.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mirror_subscribe: Option<KernelBrowserOpenMirror>,
    },
    Close {
        tab_id: String,
        generation: u64,
    },
    /// MP-08/MP-10: protocol 629 live layout mutation, preserving mirror attachments.
    Resize {
        tab_id: String,
        generation: u64,
        width: u32,
        height: u32,
    },
    Navigate {
        tab_id: String,
        generation: u64,
        url: String,
    },
    /// Protocol 986: a person asks Chrome itself to show a Tab. The host refuses an agent.
    ShowTab {
        tab_id: String,
        generation: u64,
    },
    /// Row 502 (protocol 1040): mute or unmute a Tab through Chromium's native tab mute state (both people and agents).
    Mute {
        tab_id: String,
        generation: u64,
        muted: bool,
    },
    Snapshot {
        tab_id: String,
        generation: u64,
    },
    /// MP-08/MP-10: protocol 920: the CSS cursor the page shows at this CSS point, for a viewer that shows the page as
    /// video; answers `{ generation, cursor }` with a cursor keyword.
    PointerCursor {
        tab_id: String,
        generation: u64,
        x: u32,
        y: u32,
    },
    /// Cancel an observed download in the current host generation (937/386).
    CancelDownload {
        tab_id: String,
        generation: u64,
        download_id: String,
    },
    Input {
        tab_id: String,
        generation: u64,
        input: KernelBrowserInput,
    },
    /// Protocol 630/233: answer the current kernel-owned page dialog.
    Dialog {
        tab_id: String,
        generation: u64,
        document_id: String,
        dialog_id: String,
        action: KernelBrowserDialogAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_text: Option<String>,
    },
    Screenshot {
        tab_id: String,
        generation: u64,
    },
    Unsubscribe {
        subscription_id: String,
        generation: u64,
    },
}

impl KernelBrowserCommand {
    /// Row 2273 (WORK_RULES 12, agent parity): Browser operations an admitted agent of this
    /// kernel's owner may run on any of the owner's machines, matching what the owner may do and
    /// see in the Browser. Direct payment-unaware `PasteSecret` and desktop `Computer` leases
    /// stay on their dedicated terminal/MCP paths.
    pub(crate) fn open_to_owner_agent(&self) -> bool {
        match self {
            Self::Room { command, .. } => command.open_to_owner_agent(),
            Self::PasteSecret { .. }
            | Self::GrantLeasedComputer { .. }
            | Self::RevokeLeasedComputer { .. }
            | Self::Computer { .. } => false,
            Self::DownloadsWait { .. }
            | Self::RevealDownload { .. }
            | Self::Restart
            | Self::SignedInSites
            | Self::SignOutSite { .. }
            | Self::StateWait { .. }
            | Self::MirrorSubscribe { .. }
            | Self::MirrorNext { .. }
            | Self::MirrorClose { .. }
            | Self::MirrorInput { .. }
            | Self::DisplayCapture { .. }
            | Self::DisplayTakeover { .. }
            | Self::DisplayRelease { .. }
            | Self::DisplayActors
            | Self::DisplaySubscribe { .. }
            | Self::DisplayNext { .. }
            | Self::DisplaySuspend { .. }
            | Self::DisplayResume { .. }
            | Self::DisplayPark { .. }
            | Self::DisplayFilm { .. }
            | Self::DisplayFocus { .. }
            | Self::DisplayAck { .. }
            | Self::DisplayInput { .. }
            | Self::Start
            | Self::State
            | Self::Stop
            | Self::Open { .. }
            | Self::Close { .. }
            | Self::Resize { .. }
            | Self::Navigate { .. }
            | Self::ShowTab { .. }
            | Self::Mute { .. }
            | Self::Snapshot { .. }
            | Self::PointerCursor { .. }
            | Self::CancelDownload { .. }
            | Self::Input { .. }
            | Self::Dialog { .. }
            | Self::Screenshot { .. }
            | Self::Unsubscribe { .. } => true,
        }
    }

    /// Row 2273: read-only Browser commands that may be repeated safely without going through the
    /// 256 KiB durable gateway write ledger (which would replace large screenshots/frames/snapshots
    /// with `GatewayWriteCompleted` and fill the write ledger during display polling).
    pub(crate) fn is_read(&self) -> bool {
        match self {
            Self::Room { command, .. } => command.is_read(),
            Self::State
            | Self::StateWait { .. }
            | Self::Snapshot { .. }
            | Self::Screenshot { .. }
            | Self::DisplayCapture { .. }
            | Self::DisplayNext { .. }
            | Self::MirrorNext { .. }
            | Self::DisplayActors
            | Self::SignedInSites
            | Self::DownloadsWait { .. } => true,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelBrowserOwnerScope {
    Person,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelBrowserDialogAction {
    Accept,
    Dismiss,
}

/// MP-08/MP-10/MP-11: allocated519; only owner-issued references select regions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KernelBrowserDisplayTarget {
    Region {
        mirror_subscription_id: String,
        document_id: String,
        sequence: u64,
        region_id: String,
    },
    BrowserChrome {
        window_generation: u64,
    },
    /// MP-08/MP-10/MP-11 protocol 530: one popup of the band's window (menu,
    /// omnibox dropdown, extension popup, bubble) by its kernel-issued id from
    /// the Browser state's `chrome_window.auxiliary`.
    BrowserAuxiliary {
        window_generation: u64,
        auxiliary_id: u64,
    },
    /// MP-08/MP-10/MP-11 protocol 560: the owner's view of the Chrome window's page area. Bound to
    /// the window epoch, never to a Tab or document; Tab create, switch and navigation keep it.
    BrowserWindow {
        window_generation: u64,
    },
}

/// Non-primary buttons supported by Chrome and mirrored page clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelBrowserButton {
    Middle,
    Right,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KernelBrowserInput {
    Click {
        x: u32,
        y: u32,
        /// Protocol 530: absent means the primary button.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        button: Option<KernelBrowserButton>,
    },
    /// Protocol 530: a primary-button drag (the band's Tab reorder).
    Drag {
        x: u32,
        y: u32,
        to_x: u32,
        to_y: u32,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
        /// MP-08/MP-11 protocol517: bounded CDP modifier bitset (carried from 498).
        #[serde(
            default,
            deserialize_with = "deserialize_key_modifiers",
            skip_serializing_if = "key_modifiers_empty"
        )]
        modifiers: u8,
    },
    Scroll {
        x: u32,
        y: u32,
        delta_x: i32,
        delta_y: i32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelBrowserRequest {
    pub command: KernelBrowserCommand,
}

/// MP-08/MP-11: element IDs are scoped to a caller-bound sanitized document epoch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum KernelBrowserMirrorAction {
    /// Protocol 482: `x`/`y` are the viewer's CSS offset inside the node's box;
    /// the kernel clamps them to the live box and hit-tests before dispatch.
    Click {
        node_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
        /// Right and middle clicks reach the page. Omission means the primary button.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        button: Option<KernelBrowserButton>,
    },
    /// B3: the pointer over the page with no button held (hover menus, tooltips, mouseenter/leave). A move the
    /// kernel cannot place (a node off its viewport, a changed target) is dropped: it has no outcome to report.
    Move {
        node_id: String,
        x: f64,
        y: f64,
    },
    /// B3: the viewer's pointer left the page: the kernel's mouse leaves it too (mouseout/leave, :hover ends).
    Leave {},
    Focus {
        node_id: String,
    },
    /// Protocol 482: without `node_id`, text goes to the live native focus.
    Text {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node_id: Option<String>,
        text: String,
    },
    Scroll {
        node_id: String,
        delta_x: i32,
        delta_y: i32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        x: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
    },
    /// Protocol 482 viewer-owned scroll: the kernel follows the viewer's
    /// position (window when `node_id` is absent).
    ScrollTo {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        node_id: Option<String>,
        x: f64,
        y: f64,
    },
    Key {
        key: String,
    },
    Selection {
        anchor_id: String,
        anchor_offset: u32,
        focus_id: String,
        focus_offset: u32,
    },
    /// Protocol 492: the viewer's focus left this control; the kernel blurs it
    /// only while it is still the live focus.
    Blur {
        node_id: String,
    },
    /// Protocol 492: a control state committed by the viewer's own UI (a select
    /// pick, a date/time/color/range picker, a multiple select's option).
    Set {
        node_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checked: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected_index: Option<i32>,
    },
    Coordinate {
        input: KernelBrowserInput,
    },
}

fn key_modifiers_empty(value: &u8) -> bool {
    *value == 0
}
fn deserialize_key_modifiers<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u8, D::Error> {
    let value = u8::deserialize(deserializer)?;
    if value > 15 {
        return Err(serde::de::Error::custom("invalid key modifiers"));
    }
    Ok(value)
}

/// Protocol 1025: optional inline `mirror_subscribe` payload carried on `KernelBrowserCommand::Open`.
/// Never carries `audience` or `observed_by`; the kernel stamps both identically to `MirrorSubscribe`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KernelBrowserOpenMirror {
    pub device_scale_factor: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigation_preview: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_requirements: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_absent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport_first: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visited_links: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_delta: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_splice: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_initial_packet: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known_sheets: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known_fonts: Vec<String>,
}
