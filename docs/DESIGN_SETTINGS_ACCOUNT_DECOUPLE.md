# Decouple Account from Settings & OSS UI Extension Slots (Row 1402)

**Status:** Design note (L22 UI-to-OSS prerequisite; zero protocol bump, zero cargo builds)  
**Repos covered:** `chariox` (OSS) and `chariox-cloud` (`apps/web`, `packages/terminal-os-model`, `packages/terminal-domain`)

---

## 1. Product Rule & Problem Today

**Product rule:**
- **Settings is for everyone** (self-hosted OSS, local Chariox Desktop, and Chariox Cloud). Clicking the **Settings** tile in the dock always opens Settings directly. Settings contains **no** Cloud Account link and **no** Log out button.
- **Account + Log out are Cloud-only.** They live behind a dedicated **Account icon at the far right of the top bar**, rendered **only** for Cloud users — never on the dock, never on the desktop, and never inside Settings.
- **Zero Cloud code or upsell copy in OSS.** Self-hosted and local builds ship zero Cloud components, zero Cloud vocabulary (`scripts/oss-boundary-guard.mjs`), and zero `"Join Chariox Cloud to use this"` placeholders.

### What is coupled today (observed in `chariox-cloud/apps/web`)

1. **Dock Settings tile is hijacked by `AccountMenu` on desktop:**
   - `apps/web/src/terminal-os/dock-layer.tsx:32` intercepts `onSettings` whenever `account` is non-null and opens `AccountMenu` (`apps/web/src/terminal-os/account-menu.tsx`) beside the dock tile, mixing Cloud profile (`profileHref: "/settings"`), **Settings** (`open-settings`), and **Log out** (`account.items`).
   - Because `apps/web/src/terminal-os/selfhosted.tsx:38` passes a fake `account: { name: "This browser", items: [] }` and `apps/web/src/desktop-local.ts:72` passes `account: { name: "Chariox Desktop", items: [] }`, even non-Cloud builds pop up `AccountMenu` showing `cloudMembershipPlaceholder` (`"Join Chariox Cloud to use this"`) above Settings.
2. **Phone Settings embeds Account + Log out:**
   - `apps/web/src/terminal-os/index.tsx:874` sets `account={compact ? null : (account ?? null)}` on `DockLayer` so the phone dock opens Settings directly, and `apps/web/src/terminal-os/settings-window.tsx:349-369` appends a hardcoded `Account` + `Log out` group at the bottom of the Settings section list.
3. **Cloud features leak directly into `terminal-os/`:**
   - `apps/web/src/terminal-os/programs/program-window.tsx:20` exports `cloudMembershipPlaceholder` (`"Join Chariox Cloud to use this"`), imported by `account-menu.tsx`, `environment-window.tsx`, `remote-job-policy.tsx`, `machines/machines-window.tsx`, and `index.tsx`.
   - `settings-window.tsx`, `settings-pages.tsx`, and `machines/machines-window.tsx` directly import Cloud-only modules (`settings-signed-in-terminals.tsx`, `machine-acquisition-settings.tsx`, `add-machine-dialog.tsx`, `machines/rent-view.tsx`, `machines/offload-machines.tsx`, `machines/images-table.tsx`, `machines/cloud-machine-view.tsx`) and Cloud vocabulary (`rent`, `offload`, `machineAcquisition`, `usageLimitResume`). Moving `terminal-os/` into OSS as-is would fail `scripts/oss-boundary-guard.mjs`.

> **Terminology note:** `settings-accounts.tsx` (`section: "accounts"`, label `"Accounts"`) manages **AI provider accounts** (Claude, Codex, OpenCode, Antigravity, Vault) on the selected kernel. It is 100% OSS and stays in Settings. Only the **Chariox Cloud user account** (profile/billing link + Log out) is Cloud-only and moves out of Settings.

---

## 2. Target UX: Desktop vs Phone Layout

| Surface | Self-hosted OSS / Local Desktop | Chariox Cloud |
| --- | --- | --- |
| **Dock `Settings` tile** | Opens `SettingsWindow` directly (1 click/tap). | Opens `SettingsWindow` directly (1 click/tap). **No** `AccountMenu` popup on the dock. |
| **Desktop top bar (`SystemBar`)** | `Toggle Dock \| Window Strip \| Status \| MachineChip \| Desks \| ProviderUsage \| Pin \| Headers \| Shortcuts \| Fullscreen` (nothing after Fullscreen). | Same, plus `.system-divider` + **Account icon button** at the **far right** (after Fullscreen). Clicking opens a right-aligned popover (`right: 8px`, `top: calc(var(--top-h) + 4px)`) with avatar + name/email -> `/settings` profile link, optional Cloud links, divider, and **Log out**. |
| **Desktop top bar auto-hide** | Unchanged. | Opening the top-bar Account popover sets the existing `.provider-menu-open` (or `.top-bar-menu-open`) state on `.shell` so `.topbar-auto-hide .system-bar` stays pinned visible until the popover closes (`prototype-styles.ts:627`). |
| **Phone system strip (`PhoneStatusBar`)** | Clock, SIM, camera dot, battery, radios, mute only. | Unchanged — system status strip never holds an Account icon. |
| **Phone Desk top bar (`PhoneBar`, `compact`, no window open)** | `Desks \| All Windows \| Indicators \| MachineChip \| ProviderUsage \| More (⋮)` (nothing after `⋮`). | Same, plus **Account icon button** (`44×44 px` `--touch-target`, circular initial/person icon) at the **far right** of `.phone-bar`. Tapping opens a right-aligned `.phone-bar-menu` popover with Profile link + **Log out** (dismissible via tap-outside, `Escape`, or Android/phone back via `PhoneSheet`). |
| **Phone Window top bar (`phone-controls`, window open)** | Unchanged (`Window Menu \| Title \| Indicators \| MachineChip \| Working Count \| ⋮`). | Kept uncluttered (390 px width stays intact; no permanent extra icon in `phone-controls`). Returning to Desk exposes the far-right Account icon immediately; optionally Cloud may also register Account + Log out at the bottom of the `⋮` overflow menu when a window is open so sign-out never requires leaving a full-screen window. |
| **Settings (`SettingsWindow`)** | Appearance, Notifications, Machines (local/paired kernels + External agent access), Lock screen, Software Update, Apps, Accounts (provider accounts), Voice, Extensions, Skills, Slices. **Zero** Account/Log-out group, **zero** Cloud placeholders. | Same OSS sections + Cloud-contributed subsections inside `Settings > Machines` (`Signed-in terminals`, `Machine acquisition`, Cloud `Add this machine` enrollment). **Zero** Cloud Account / Log-out rows inside Settings on desktop or phone. |
| **Desktop / Dock** | No Account icon or tile ever. | No Account icon or tile ever. |

---

## 3. Generic OSS UI Extension Slot Contract

The OSS shell (`terminal-os/`) accepts a single optional `extensions?: TerminalOsExtensions` registry on `TerminalOsOptions`. The contract uses **only neutral OSS types** (`KernelId`, `OutlineKernel`, `Navigator`, `ClientStorage`, `ReactNode`, plain action descriptors) — zero Cloud concepts, zero `Account`, zero `MachinesHost`, zero rental/billing identifiers.

```ts
// Neutral OSS contract (lives in terminal-os/extensions.ts — moves to OSS in L22)
export interface TerminalOsExtensions {
  /** Slot 1: Far-right top bar items (desktop SystemBar & phone Desk PhoneBar). */
  readonly topBarRight?: readonly TopBarExtensionItem[]
  /** Slot 2: Whole Settings sections or subsections contributed into an OSS section. */
  readonly settings?: SettingsExtensions
  /** Slot 3: Machines window header actions, extra tabs, sections, and per-row actions. */
  readonly machines?: MachinesExtensions
  /** Slot 4: Optional host-level banners/overlays (e.g. signed-out re-auth banner, invite flow). */
  readonly shellOverlays?: readonly ShellOverlayExtension[]
}
```

### 3.1 Slot 1 — `top-bar.right`

```ts
export interface TopBarSlotContext {
  readonly compact: boolean
  readonly host: HTMLElement
  /** Keeps auto-hidden desktop top bar revealed while a contributed menu is open. */
  readonly onMenuOpenChange: (open: boolean) => void
  readonly reportError: (source: string, error: unknown) => void
}

export interface TopBarExtensionItem {
  readonly id: string
  readonly order?: number
  readonly render: (context: TopBarSlotContext) => ReactNode
}
```

- **OSS rendering:**
  - In `SystemBar` (`system-bar.tsx:199`), right after the Fullscreen button: if `topBarRight.length > 0`, render `<span className="system-divider" aria-hidden="true" />` followed by each item in sorted `order`. When empty (OSS self-hosted / local Desktop), render `null`.
  - In `PhoneBar` (`phone-bar.tsx:92`), right after the `More (⋮)` button on the Desk `<header className="phone-bar">`: render each `topBarRight` item with `compact: true`.
- **Cloud contribution (`cloud-account-top-bar.tsx`):**
  - Registers one item `{ id: "cloud-account", order: 100, render }` that renders the far-right avatar/account icon button (`data-action="account-menu"`, `aria-label="Account"`, `aria-haspopup="menu"`) and a portal popover anchored to the button's bottom-right edge containing:
    1. Profile link (`href: "/settings"`, avatar initial + display name + email),
    2. Optional Cloud account links,
    3. Divider + **Log out** button calling `signOutOfBrowser(...)` and `data.purge()`.
  - Also registers a `shellOverlays` item rendering the `"Signed out"` -> `"Sign in"` banner (`signInHref`) when the Cloud session expires, replacing the hardcoded `signedOut && account?.signInHref` branch in `index.tsx:886`.

### 3.2 Slot 2 — `settings.sections` & `settings.section.<id>`

```ts
export interface SettingsSlotContext {
  readonly kernels: readonly OutlineKernel[]
  readonly selectedKernel: OutlineKernel | null
  readonly navigator: Navigator
  readonly storage: ClientStorage
  readonly compact: boolean
  readonly openVault: (kernel: OutlineKernel) => void
  readonly reportError: (source: string, error: unknown) => void
}

export interface SettingsSectionContribution {
  readonly id: string
  readonly label: string
  readonly icon: string
  readonly order?: number
  readonly render: (context: SettingsSlotContext) => ReactNode
}

export interface SettingsSubsectionContribution {
  readonly targetSection: WorkspaceSettingsSection // e.g. "machines"
  readonly id: string
  readonly label?: string
  readonly placement?: "before-list" | "after-list"
  readonly order?: number
  readonly render: (context: SettingsSlotContext) => ReactNode
}

export interface SettingsExtensions {
  readonly sections?: readonly SettingsSectionContribution[]
  readonly subsections?: readonly SettingsSubsectionContribution[]
}
```

- **OSS rendering (`settings-window.tsx` & `settings-pages.tsx`):**
  - `SettingsWindow` renders the core OSS `settingsSections` plus any contributed `extensions.settings.sections` in the sidebar list.
  - Inside `Settings > Machines` (and any other OSS section), `settings-pages.tsx` renders matching `subsections` at `before-list` (e.g., enrollment trigger) and `after-list` (e.g., extra host-managed sections).
  - Self-hosted OSS keeps its own local pairing flow (`machineEnrollment: { kind: "pairing", setup }`) and `External agent access` natively in OSS.
- **Cloud contribution (`cloud-settings-extension.tsx`):**
  - Contributes to `targetSection: "machines"` only:
    - `before-list`: Cloud `Add this machine` enrollment button & `AddMachineDialog` (wrapping `cloudAddMachineHost` + `cloudKernelCopyHost`).
    - `after-list`: `Signed-in terminals` (`SettingsSignedInTerminals`) and `Machine acquisition` (`MachineAcquisitionSettings`, lazy-loaded).
  - **Explicitly does NOT contribute any Account or Log out section to Settings.**

### 3.3 Slot 3 — `machines.actions` (Header, Tabs, Sections & Row Actions)

```ts
export interface MachinesSlotContext {
  readonly navigator: Navigator
  readonly outline: readonly OutlineKernel[]
  readonly compact: boolean
  readonly notify: (message: string) => void
  readonly openVault: (kernel: OutlineKernel) => void
}

export interface MachinesTabContribution {
  readonly id: string
  readonly label: string
  readonly badge?: (context: MachinesSlotContext) => number
  readonly render: (context: MachinesSlotContext) => ReactNode
}

export interface MachinesRowAction {
  readonly id: string
  readonly label: string
  readonly icon?: string
  readonly destructive?: boolean
  readonly run: () => void | Promise<void>
}

export interface MachinesExtensions {
  /** Extra buttons in the Machines window header (e.g. Cloud launch action). */
  readonly headerActions?: readonly { readonly id: string; readonly render: (context: MachinesSlotContext) => ReactNode }[]
  /** Extra tabs beside the OSS "Machines" process tree tab (e.g. Cloud saved images). */
  readonly tabs?: readonly MachinesTabContribution[]
  /** Extra panels/overlays owned by the host (e.g. Cloud managed-machine list & launch sheet). */
  readonly extraSections?: readonly { readonly id: string; readonly render: (context: MachinesSlotContext) => ReactNode }[]
  /** Extra context-menu actions for a specific machine row. */
  readonly rowActions?: (kernel: OutlineKernel, context: MachinesSlotContext) => readonly MachinesRowAction[]
}
```

- **OSS rendering (`machines/machines-window.tsx`):**
  - Owns only the neutral OSS machine & process tree (`MachineTree`, `process-tree.ts`, `use-process-samples.ts`), offline/removed kernels, kernel restart/forget, and direct kernel-to-kernel copy (`CopyHere`).
  - Renders `extensions.machines.headerActions`, `tabs`, `extraSections`, and `rowActions` when supplied; renders cleanly with zero empty tabs or placeholders when absent.
- **Cloud contribution (`cloud-machines-extension.tsx`):**
  - Lazy-loads `cloud-machines-host.ts` and all Cloud managed-VM UI (`new-machine-sheet.tsx`, `launch-form.tsx`, `rent-view.tsx`, `rent-progress.tsx`, `images-table.tsx`, `offload-machines.tsx`, `cloud-machine-view.tsx`) strictly inside Cloud, plugging them into `headerActions`, `tabs`, `extraSections`, and `rowActions`.

---

## 4. Verification Against `scripts/oss-boundary-guard.mjs`

This slot architecture is designed so OSS has **zero** Cloud code and requires **zero** new allowlist entries in `scripts/oss-boundary-guard.mjs` (`AGENTS.md` Rule 7):

1. **Vocabulary & Provider Guard (`PROVIDER_PATTERNS` + `VOCABULARY_PATTERNS`):**
   - `scripts/oss-boundary-guard.mjs:19-39` rejects `rent`/`rental`, `price`/`pricing`, `billing`/`invoice`, `auto-stop`, `reimage`, `compute-class`, `hourly`, `chariox.com`, and cloud-provider names in OSS product code.
   - Because `rent-view.tsx`, `rent-state.ts`, `rent-progress.tsx`, `machine-acquisition-settings.tsx`, `cloud-machine-view.tsx`, `offload-machines.tsx`, `cloud-machines-host.ts`, and `cloudMembershipPlaceholder` remain exclusively in `chariox-cloud` and are injected via neutral `TerminalOsExtensions` slots, **every file in the OSS web shell passes `oss-boundary-guard.mjs` with 0 findings and 0 allowlist entries**.
2. **Control-Plane API Path & Request Guard (`PATH_SCAN_ROOTS`):**
   - Once the OSS web shell moves to `chariox` (e.g., `packages/web-shell/` or `apps/web/`), add that root to `PATH_SCAN_ROOTS` in `scripts/oss-boundary-guard.mjs` so no future PR can re-introduce `/api/...` Cloud paths or Cloud account fetches into OSS UI code.
3. **Bundle Isolation Guard (`apps/web/src/selfhosted-bundle.ts:35-36`):**
   - Extend the existing `esbuild` metafile assertion in `bundleSelfHostedTerminal` to fail if the self-hosted bundle pulls in **any** module under `cloud-extensions/`, `platform/cloud-*`, `control-plane-cloud/`, `react/account/`, or `terminal/api`.
4. **Initial Bundle Budget (`web.initial_bundle_brotli_bytes`, ceiling `529,500 B`):**
   - Cloud's `CloudAccountTopBarItem` is tiny (~1.5 KB raw, replacing the already-bundled `AccountMenu`), while `CloudMachinesExtension` and `CloudSettingsExtension` stay in deferred lazy chunks. Self-hosted and local Desktop bundles shrink by dropping `AccountMenu` and `cloudMembershipPlaceholder`.

---

## 5. Complete File & Component Inventory

### 5.1 `chariox-cloud/apps/web` — OSS-Bound Shell Files to Modify

| File | Current coupling | Change in L22 |
| --- | --- | --- |
| `apps/web/src/terminal-os/index.tsx` | Accepts `account?: Account`, `machines?: MachinesHost`, `terminalRevocations`, `remoteJobs`, `invites`; passes `account` to `DockLayer` (desktop) and `SettingsWindow` (phone); renders `signedOut && account?.signInHref` and `cloudMembershipPlaceholder`. | Replace Cloud-specific options with `extensions?: TerminalOsExtensions`; remove `account` prop from `DockLayer` and `SettingsWindow`; forward `extensions.topBarRight` to `SystemBar` & `PhoneBar`, `extensions.settings` to `SettingsWindow`, `extensions.machines` to `MachinesWindow`, `extensions.shellOverlays` to shell layer. |
| `apps/web/src/terminal-os/system-bar.tsx` | No right-end extension slot after Fullscreen button (`line 198`). | Add `rightSlot?: readonly TopBarExtensionItem[]` prop + `onMenuOpenChange` callback; render `.system-divider` + slot items at far right only when non-empty. |
| `apps/web/src/terminal-os/phone-bar.tsx` | No right-end extension slot after `More (⋮)` button (`line 92`). | Add `rightSlot?: readonly TopBarExtensionItem[]` prop; render at far right of `<header className="phone-bar">` on Desk (44×44 px touch targets). |
| `apps/web/src/terminal-os/dock-layer.tsx` | Imports `AccountMenu`; intercepts `onSettings` to open `AccountMenu` when `account` is set (`line 32, 41`). | Remove `AccountMenu` import, `account` prop, and `accountAnchor` state; `onSettings` always calls `openSettings()` directly. |
| `apps/web/src/terminal-os/dock.tsx` & `use-dock.ts` | Holds `account` anchor state (`use-dock.ts:37-38`) and Settings-tile anchor passing (`dock.tsx:73`). | Delete `account`/`setAccount` state from `use-dock.ts`; simplify `onSettings: () => void` in `dock.tsx`. |
| `apps/web/src/terminal-os/settings-window.tsx` | Accepts `account?: Account \| null`, `terminalRevocations`, `machineAcquisition`, `usageLimitResume`, `machineTypes`; renders phone-only `Account` + `Log out` group (`lines 349-369`). | Delete `account` prop and lines 349-369 completely; accept `extensions?: SettingsExtensions` and render contributed sections cleanly. |
| `apps/web/src/terminal-os/settings-pages.tsx` | Imports `AddMachineDialog`, `MachineAcquisitionSettings`, `SettingsSignedInTerminals` directly (`lines 6, 13, 23, 111, 123-124`). | Render `extensions?.subsections` for `targetSection === "machines"` (`before-list` / `after-list`); keep only OSS pairing (`AddKernel` / `SetupRows`), `SettingsKernelInventory`, and `SettingsAgentAccess` in OSS. |
| `apps/web/src/terminal-os/machines/machines-window.tsx` (+ `machine-rows.ts`) | Imports `MachinesHost` (`rentOptions`, `rent`, `offloadAction`, `imageAction`), `cloudMembershipPlaceholder`, `CloudMachineView`, `ImagesTable`, `OffloadMachines`. | Strip Cloud rental/images/offload imports; render OSS machine/process tree + `extensions?.machines` (`headerActions`, `tabs`, `extraSections`, `rowActions`). |
| `apps/web/src/terminal-os/programs/program-window.tsx` | Exports `cloudMembershipPlaceholder` (`"Join Chariox Cloud to use this"`, `line 20`). | Delete `cloudMembershipPlaceholder` completely. |
| `apps/web/src/terminal-os/environment-window.tsx` & `remote-job-policy.tsx` | Renders `cloudMembershipPlaceholder` when Cloud remote jobs are absent (`environment-window.tsx:208`). | Omit absent host-extension sections cleanly instead of showing a Cloud upsell placeholder. |
| `apps/web/src/terminal-os/selfhosted.tsx` | Passes fake `account: { name: "This browser", items: [] }` (`line 38`). | Remove `account` completely; mount with no Cloud extensions. |
| `apps/web/src/desktop-local.ts` | Passes fake `account: { name: "Chariox Desktop", items: [] }` (`line 72`). | Remove `account` completely; mount with no Cloud extensions. |
| `apps/web/src/terminal-os/prototype-styles.ts` & `phone-shell-styles.ts` | Dock-anchored `.account-menu` rules; `.topbar-auto-hide` tracks `.provider-menu-open`. | Style `.top-bar-account-button` (far-right avatar icon) and right-aligned `.top-bar-account-menu` (desktop & phone); keep `.topbar-auto-hide` open while active; delete dock-side `.account-menu` positioning. |

### 5.2 `chariox-cloud/apps/web` — Cloud-Only Files (Stay in Cloud as Published Extensions)

| File(s) | Role in Cloud Extension |
| --- | --- |
| `apps/web/src/terminal-os-cloud.ts` | Cloud composition root: builds `extensions: createCloudUiExtensions(...)` and passes it to `mountTerminalOs`. |
| `apps/web/src/terminal-os/account-menu.tsx` -> `apps/web/src/cloud-extensions/cloud-account-top-bar.tsx` | Moves out of `terminal-os/` into Cloud extension; implements `top-bar.right` icon + right-aligned popover (Profile `/settings` + **Log out**) + `shellOverlays` signed-out banner. |
| `apps/web/src/terminal-os/settings-signed-in-terminals.tsx`, `machine-acquisition-settings.tsx`, `add-machine-dialog.tsx` | Moved under `cloud-extensions/` and registered via `settings.section.machines`. |
| `apps/web/src/terminal-os/machines/{cloud-machine-chunk.ts,cloud-machine-view.tsx,cloud-machine-views.ts,images-table.tsx,launch-form.tsx,machine-choice.tsx,machine-setup-fields.tsx,new-machine-sheet.tsx,offload-machines.tsx,rent-progress.tsx,rent-state.ts,rent-view.tsx,run-on-menu.tsx,start-from-menu.tsx}` | Moved under `cloud-extensions/machines/` and registered via `extensions.machines`. |
| `apps/web/src/platform/cloud-*.ts`, `apps/web/src/react/account/browser-sign-out.ts`, `apps/web/src/react/HeaderAccountMenu.tsx`, `packages/control-plane-cloud/` | Remain strictly Cloud-only (unchanged ownership; never imported by OSS shell). |

### 5.3 `chariox-cloud/packages/` & `chariox` (OSS)

| Repo / File | Change |
| --- | --- |
| `chariox-cloud/packages/terminal-os-model/src/view-preferences.ts` | No Cloud sections exist in `settingsSections` (keep `"accounts"` as Provider Accounts); optionally allow string extension section IDs in `loadSettingsSection` / `saveSettingsSection` with safe fallback to `"appearance"`. |
| `chariox-cloud/packages/terminal-domain/` | Move `machinesInventoryResource` and `machinesRentOptionsResource` (Cloud rental cache keys) out of OSS-bound `terminal-domain` into Cloud's extension package (or register via generic `ResourceKey` factory). |
| `chariox/scripts/oss-boundary-guard.mjs` | Zero changes today; once OSS web shell moves into `chariox` in L22-P3, add its source directory to `PATH_SCAN_ROOTS` with **zero** new allowlist entries. |
| `chariox/apps/kernel/` & `chariox/apps/cli/` | **Zero changes** — no daemon or relay protocol version bump required. |

---

## 6. Phased L22 Implementation & Verification Plan

| Phase | Scope | Verification |
| --- | --- | --- |
| **L22-P1 (UX Decouple)** | Move Account + Log out to far-right top bar (`SystemBar` on desktop, `PhoneBar` on phone); Settings dock tile opens `SettingsWindow` directly everywhere; remove phone Settings `Account` group; drop fake `account` in `selfhosted.tsx` & `desktop-local.ts`; delete `cloudMembershipPlaceholder`. | Update & run `account-chip-label.test.tsx`, `dock-features.test.tsx`, `shell.test.tsx`, `phone-ui-actions.test.tsx`, `settings` tests; visual Playwright check on desktop (1440×900, normal + auto-hide top bar) and phone (390×844, Cloud + self-hosted); `test:initial-bundle-budget` stays `<= 529,500 B`. |
| **L22-P2 (Extension Slots)** | Introduce `TerminalOsExtensions` (`top-bar.right`, `settings.*`, `machines.*`, `shellOverlays`); migrate Cloud Account, Cloud Settings subsections, and Cloud Machines UI into `apps/web/src/cloud-extensions/`; tighten `selfhosted-bundle.ts` metafile guard. | `bundleSelfHostedTerminal()` asserts `cloudInputs.length === 0`; run `oss-boundary-guard.mjs` vocabulary check against `apps/web/src/terminal-os/` expecting **0 findings**; full Cloud + self-hosted Machines/Settings tests green. |
| **L22-P3 (Move Shell to OSS)** | Publish/move `terminal-os/` + `terminal-os-model` into `chariox` (OSS) and wire `scripts/oss-boundary-guard.mjs` over it; `chariox-cloud` mounts OSS shell + Cloud extensions. | `pnpm lint:rules` (`oss-boundary-guard` 0 findings, 0 allowlist additions) in `chariox`; Cloud web build + hosted desktop/phone acceptance drills pass with zero UX regression. |

---

## 7. Open Decisions for Owner Sign-Off Before L22-P1

1. **Phone in-window access to Account / Log out:** Confirm whether having the Account icon at the far right of the **Desk** top bar (`.phone-bar`) only is sufficient (1 swipe/tap back to Desk -> tap Account icon), or whether Cloud should also place an `Account` / `Log out` entry at the bottom of the `⋮` overflow menu when a full-screen window is open on phone.
2. **Account icon visual on the top bar:** Confirm whether the far-right top-bar button should show a compact **single-letter circular avatar** (matching the existing `.avatar` in `account-menu.tsx`, with full name + email in tooltip & popover) or a neutral **person outline icon** (`<Icon name="people" />` / user icon).
