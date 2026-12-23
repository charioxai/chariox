# Chariox Mail — Thunderbird for Android Parity Inventory

Derived from `github.com/thunderbird/thunderbird-android` at commit `a58f69a1f89b09007544c14d13f48177c2455ecc` (2026-12-02) by auditing its preference XMLs (`general_settings.xml`, `account_settings.xml`, `folder_settings_preferences.xml`), Jetpack Compose account settings builders (`feature/account/settings/impl`), menu XMLs (`legacy/ui/legacy/src/main/res/menu/*.xml`), and feature modules (`feature/autodiscovery`, `feature/mail`, `feature/notification`, `feature/account/oauth`, `feature/settings/import`, `core/common/action/SwipeAction.kt`).

Every functional feature maps to a Chariox Mail design, target phase (`M1`–`M5`, or `Post-v1` / `Out`), and live validation cell (`mail/*`).

## 1. Accounts & Setup

| ID | Thunderbird for Android feature (source ref) | Chariox Mail design | Phase | Cell |
|---|---|---|---|---|
| ACC-01 | Multiple mail accounts (`feature/account/core`) | Unlimited accounts per kernel, isolated per-account SQLite tables + Vault credentials | M1 | `mail/M1-ADD-APPPW` |
| ACC-02 | Unified Inbox toggle (`general_settings.xml:show_unified_inbox`) | Unified Inbox view merging INBOX (and configurable folders) across accounts, with per-account color badges | M1 (basic), M3 (full) | `mail/M3-PARITY` |
| ACC-03 | Account name & color (`GeneralSettingId.NAME`, `GeneralSettingId.COLOR`) | Per-account display name and color chip from Chariox palette tokens (`--actor-*` + custom swatches) | M3 | `mail/M3-PARITY` |
| ACC-04 | Account avatar: monogram, image, or icon (`GeneralSettingId.AVATAR_*`) | Monogram/image/icon avatar per account in switcher and unified list | M3 | `mail/M3-PARITY` |
| ACC-05 | Multiple identities / aliases per account (`SendingMailSettingsId.MANAGE_IDENTITIES`, `edit_identity_menu.xml`) | Per-account identities: name, email, reply-to, description, per-identity signature, default identity selector | M3 | `mail/M3-PARITY` |
| ACC-06 | Signatures: enable, text, position above/below quoted text (`SendingMailSettingsId.COMPOSITION_DEFAULT`, `edit_identity_menu.xml`) | Per-identity plain/HTML signature with configurable placement (above/below quote) and `-- ` delimiter | M3 | `mail/M3-PARITY` |
| ACC-07 | Autoconfig discovery: ISPDB, provider `autoconfig.`/`.well-known`, MX-domain lookup (`feature/autodiscovery/autoconfig/*`) | Bundled Thunderbird ISPDB + HTTPS `autoconfig.<domain>` / `.well-known/autoconfig/mail/config-v1.1.xml` via `BrokerSocket` TLS port `443` (`capabilities.tcp` dynamic hosts) + MX lookup + Microsoft Autodiscover + DNS SRV (RFC 6186) | M1 | `mail/M1-AUTOCONFIG` |
| ACC-08 | Manual incoming (IMAP) & outgoing (SMTP) server setup (`FetchingMailSettingsId.IN_COMING_SERVER`, `SendingMailSettingsId.OUTGOING_SERVER`) | Manual fallback form (host, supported port in `[143, 465, 587, 993, 2525]`, TLS/STARTTLS, username, auth method; unsupported ports rejected upfront with `UNSUPPORTED_PORT`) only when autoconfig fails or user edits | M1 | `mail/M1-AUTOCONFIG` |
| ACC-09 | OAuth 2.0 sign-in for Google, Microsoft, Yahoo, AOL (`TbOAuthConfigurationFactory.kt`, `feature/account/oauth`) | Kernel-browser OAuth 2.0 + PKCE with kernel-owned redirect (loopback for Google/Microsoft; kernel-browser scheme/loopback for Yahoo/AOL); refresh token stored in Vault; owner approves consent + `app_binding_permission` | M2 | `mail/M2-MS-OAUTH`, `mail/M2-YAHOO-OAUTH`, `mail/M2-GMAIL-OAUTH` |
| ACC-09b | OAuth 2.0 sign-in for Fastmail (`TbOAuthConfigurationFactory.kt:createFastmailConfiguration`) | Explicitly deferred to Post-v1 (Fastmail third-party OAuth requires partner client registration; M1 supports Fastmail via scoped app passwords; see `docs/MAIL.md` §9) | Post-v1 | — |
| ACC-10 | App password / password sign-in (`feature/account/setup`) | Agent-assisted or direct app-password setup; secret captured via redacted Vault card or kernel browser; stored only in Vault | M1, M2 | `mail/M1-ADD-APPPW`, `mail/M2-GMAIL-APPPW` |
| ACC-11 | Server certificate validation & custom trust (`feature/account/server/certificate`) | Strict TLS 1.2+/1.3 verification in kernel broker; clear warning card on untrusted/self-signed cert (never silent bypass) | M1 | `mail/M1-AUTOCONFIG` |
| ACC-12 | Settings export & import (`feature/settings/import`) | Import non-secret account/folder/display settings from JSON; credentials stay in Vault. No export: an App's page cannot hand the person a file, and the card for a file from the App's backend is not shown while the App is open | M3 | `mail/M3-PARITY` |
| ACC-13 | Remove / reorder accounts (`account_settings_option.xml`) | Reorder accounts in rail/drawer; remove account purges local SQLite cache and revokes Vault binding | M3 | `mail/M3-PARITY` |

## 2. Folders & Sync

| ID | Thunderbird for Android feature (source ref) | Chariox Mail design | Phase | Cell |
|---|---|---|---|---|
| FLD-01 | Folder list & hierarchy, expand all (`general_settings.xml:drawerExpandAllFolder`, `folder_list_option.xml`) | Collapsible nested folder tree per account; refresh folders action (`LIST`) | M1 (flat), M3 (tree) | `mail/M3-PARITY` |
| FLD-02 | Filter folders by name (`folder_list_option.xml:filter_folders`) | Inline folder filter box in folder drawer | M3 | `mail/M3-PARITY` |
| FLD-03 | Top-group / favorite folders (`folder_settings_preferences.xml:folder_settings_in_top_group`) | Pin favorite folders to top of account/unified rail | M3 | `mail/M3-PARITY` |
| FLD-04 | Special folders mapping: Inbox, Archive, Drafts, Sent, Spam, Trash, Outbox (`account_settings.xml:folders`) | Auto-detect via IMAP `SPECIAL-USE` (RFC 6154) and Gmail `X-GM-*` attributes; manual override in account settings; local Outbox | M1 | `mail/M1-SEND`, `mail/M1-OFFLINE` |
| FLD-05 | Subscribed folders only (`account_settings.xml:subscribed_folders_only`) | Toggle `LSUB` vs `LIST` per account | M3 | `mail/M3-PARITY` |
| FLD-06 | Per-folder visibility, sync, push, notifications (`folder_settings_preferences.xml`) | Per-folder toggles: visible, sync enabled, IDLE push enabled, notifications enabled, top-group pin | M3 | `mail/M3-PARITY` |
| FLD-07 | Folder sync window & limits: local folder size, sync from age, max message download size (`FetchingMailSettingsId.LOCAL_FOLDER_SIZE`, `SYNC_MESSAGE_FROM`, `FETCH_MESSAGE_UP_TO`) | Per-account defaults (e.g. 250 msgs / 30 days / 128 KiB initial fetch, full body on open); configurable in account settings | M1 (defaults), M3 (UI) | `mail/M1-SYNC-PUSH`, `mail/M3-PARITY` |
| FLD-08 | IMAP IDLE push & max pushed folders + IDLE refresh interval (`FetchingMailSettingsId.MAX_FOLDER_TO_CHECK_WITH_PUSH`, `REFRESH_IDLE_CONNECTION`) | Persistent `imapflow` IDLE connections (default up to 5 folders, 24 min refresh before RFC 2177 29 min timeout); incremental CONDSTORE/QRESYNC resume on restart | M1 | `mail/M1-SYNC-PUSH` |
| FLD-09 | Polling fallback frequency (`FetchingMailSettingsId.FOLDER_POLL_FREQUENCY`, `general_settings.xml:background_ops`) | Kernel `schedule` wake fallback per folder class (never / 5m / 15m / 30m / 1h / 6h) when IDLE is unsupported or disabled | M1 | `mail/M1-SYNC-PUSH` |
| FLD-10 | Delete policy: sync server deletions, mark read on delete, delete destination, expunge policy (`FetchingMailSettingsId.SYNC_SERVER_DELETIONS`, `MARK_AS_READ_WHEN_DELETED`, `WHEN_I_DELETE_A_MESSAGE`, `ERASE_DELETED_MESSAGE_ON_SERVER`) | Configurable move-to-Trash vs mark-deleted, mark-read-on-delete, expunge immediately/on-poll/manually; Empty Trash / Empty Spam / Expunge folder actions (`message_list_option_menu.xml`) | M3 | `mail/M3-PARITY` |
| FLD-11 | Gmail labels & `X-GM-MSGID` / `X-GM-THRID` / `X-GM-LABELS` | Detect `X-GM-EXT-1` capability; map Gmail labels cleanly to tags/folders without duplicate storage; use `X-GM-THRID` when present | M2, M3 | `mail/M2-GMAIL-OAUTH`, `mail/M3-PARITY` |

## 3. Message List

| ID | Thunderbird for Android feature (source ref) | Chariox Mail design | Phase | Cell |
|---|---|---|---|---|
| LST-01 | Threaded / conversation view (`general_settings.xml:threaded_view`) | JWZ-style threading (`Message-ID`, `In-Reply-To`, `References`, normalized `Subject`, or `X-GM-THRID`), toggleable to flat list | M1 (basic), M3 (full) | `mail/M1-SEND`, `mail/M3-PARITY` |
| LST-02 | List density: Compact, Default, Relaxed (`arrays.xml:message_list_density_values`) | Three density presets mapped to Chariox spacing tokens | M3 | `mail/M3-PARITY` |
| LST-03 | Preview lines (0–6 lines) (`general_settings.xml:messagelist_preview_lines`) | Configurable snippet preview lines (0–3 lines, default 2) | M3 | `mail/M3-PARITY` |
| LST-04 | Date/time format: Contextual, Full, ISO (`arrays.xml:message_list_date_time_format_values`) | Configurable timestamp format (Contextual default, Full, ISO 8601) | M3 | `mail/M3-PARITY` |
| LST-05 | Sort order (asc/desc): Date, Arrival, Subject, Sender, Starred, Unread, Has Attachment (`message_list_option_menu.xml:set_sort_*`) | All 7 sort keys with ascending/descending toggle | M3 | `mail/M3-PARITY` |
| LST-06 | Quick filters: Unread, Starred, Has Attachment (`feature/mail/message/list`) | Filter pills in list header (All, Unread, Starred, Attachments) + starred count toggle (`show_starred_count`) | M3 | `mail/M3-PARITY` |
| LST-07 | Correspondent display, sender above subject, contact avatars & colorized monograms (`general_settings.xml:messagelist_*`) | Show correspondent names (recipients in Sent), sender-above-subject toggle, colorized monogram/avatar badges, unread background tint toggle, star icon toggle | M3 | `mail/M3-PARITY` |
| LST-08 | Multi-select & batch actions (`message_list_context_menu.xml`, `select_all`) | Checkbox/avatar-tap multi-select + Select All; batch Mark Read/Unread, Star/Unstar, Archive, Move, Copy, Spam, Delete | M3 | `mail/M3-PARITY` |
| LST-09 | Configurable left & right swipe actions (`SwipeAction.kt`, `general_settings.xml:swipe_actions`) | Configurable left/right swipe: None, Toggle Selection, Toggle Read, Toggle Star, Archive, Delete, Spam, Move; with Undo toast | M3 (web), M4 (touch/phone) | `mail/M3-PARITY`, `mail/M4-PHONE` |
| LST-10 | Pull to refresh & manual sync (`feature/mail/message/list`) | Pull-to-refresh on touch + refresh button/shortcut (`r`) on desktop | M1 (button), M4 (pull) | `mail/M1-SYNC-PUSH`, `mail/M4-PHONE` |
| LST-11 | Split-view mode: Always, Never, Landscape/Wide (`general_settings.xml:splitview_mode`) | Responsive 3-pane (folders + list + reader) on desktop, 2-pane on medium, single-pane stack on phone; user override Auto/Always/Never | M3 (desktop), M4 (phone) | `mail/M3-PARITY`, `mail/M4-PHONE` |
| LST-12 | Folder-level actions: Mark all read, Send queued messages (Outbox), Empty Spam, Empty Trash, Expunge (`message_list_option_menu.xml`) | Overflow menu on list header for folder maintenance actions with confirmation prompts | M3 | `mail/M3-PARITY` |
| LST-13 | Floating/visible compose button toggle (`general_settings.xml:show_compose_button`) | Primary Compose button in top/rail bar on desktop and FAB on phone | M1 (desktop), M4 (phone) | `mail/M1-SEND`, `mail/M4-PHONE` |

## 4. Message View (Reader)

| ID | Thunderbird for Android feature (source ref) | Chariox Mail design | Phase | Cell |
|---|---|---|---|---|
| RD-01 | HTML and plain-text rendering + toggle (`message_view_option_menu.xml:set_format_html/plain`, `messageview_body_content_type`) | Sanitized HTML inside strict sandboxed `iframe[srcdoc]` (no scripts, no forms, no navigation) + Plain-text mode + per-message toggle + fixed-width font toggle (`messageview_fixedwidth_font`) + autofit width (`messageview_autofit_width`) | M1 (basic), M3 (full) | `mail/M3-PARITY` |
| RD-02 | Remote images blocked by default + per-sender allow (`ReadingMailSettingId.SHOW_PICTURES`) | Strict CSP `img-src data: cid:` blocks all external images/tracking pixels by default; inline banner offers "Load images once" and "Always allow for <sender>" (persisted in SQLite) | M3 | `mail/M3-REMOTE-IMG` |
| RD-03 | Inline `cid:` images & MIME multipart/related (`feature/mail/message/reader`) | Resolve `cid:` parts from local MIME cache as safe `blob:`/`data:` URLs without network fetches | M3 | `mail/M3-PARITY` |
| RD-04 | Message actions: Reply, Reply All, Forward, Forward as Attachment, Edit as New (`single_message_options.xml`) | Action bar + overflow menu supporting all 5 reply/forward modes | M1 (reply/fwd), M3 (all 5) | `mail/M1-SEND`, `mail/M3-PARITY` |
| RD-05 | Refile actions: Archive, Move, Copy, Move to Drafts, Spam, Delete, Mark Unread, Star (`message_view_option_menu.xml`, `messageview_visible_refile_actions`) | Toolbar actions with configurable visible refile buttons + Undo snackbar | M1 (core), M3 (all + config) | `mail/M3-PARITY` |
| RD-06 | One-click / List-Unsubscribe (`message_view_option_menu.xml:unsubscribe`) | Parse RFC 2369 `List-Unsubscribe` and RFC 8058 `List-Unsubscribe-Post`; present safe Unsubscribe action (also exposed as `mail.unsubscribe` agent action) | M3 | `mail/M3-PARITY` |
| RD-07 | Show all headers / raw message source (`message_view_option_menu.xml:show_headers`) | Modal/drawer displaying full RFC 5322 headers (including `Authentication-Results` SPF/DKIM/DMARC summary) and raw source | M3 | `mail/M3-PARITY` |
| RD-08 | Export message as `.eml` (`message_view_option_menu.xml:export_eml`, `feature/mail/message/export`) | Download raw RFC 5322 `.eml` file via browser download / `files.export` | M3 | `mail/M3-PARITY` |
| RD-09 | Print message (`message_view_option_menu.xml:print`) | Not offered: the App sandbox ignores `window.print()`; the print stylesheet serves printing from the browser itself | M3 | `mail/M3-PARITY` |
| RD-10 | Attachments: list, preview, save/download, share (`AttachmentCard.kt`, `AttachmentViewInfoMapper.kt`) | On-demand attachment download from IMAP, cached locally; inline preview for images/PDF/text, Save via browser download, Share via Web Share API / Chariox file export | M1 (download), M3 (preview/save) | `mail/M1-SEND`, `mail/M3-PARITY` |
| RD-11 | Mark as read on view + delay (`ReadingMailSettingId.MARKED_AS_READ_ON_VIEW`) | Configurable immediately / after N seconds / manual | M3 | `mail/M3-PARITY` |
| RD-12 | Post-remove & post-mark-unread navigation (`general_settings.xml:post_remove_navigation`, `post_mark_as_unread_navigation`) | Configurable Next message / Previous message / Return to list | M3 | `mail/M3-PARITY` |
| RD-13 | Confirm actions dialog (`general_settings.xml:confirm_actions`) | Optional confirmation for Delete, Delete Starred, Delete from Notification, Spam, Discard Message, Mark All Read | M3 | `mail/M3-PARITY` |
| RD-14 | Per-message dark/light theme toggle (`message_view_option_menu.xml:toggle_message_view_theme`, `general_settings.xml:fixed_message_view_theme`) | Toggle light/dark reader background for stubborn HTML emails without changing app theme | M3 | `mail/M3-PARITY` |
| RD-15 | Download complete message when truncated (`FetchingMailSettingsId.FETCH_MESSAGE_UP_TO`) | "Download full message" button when initial fetch exceeded size limit | M3 | `mail/M3-PARITY` |

## 5. Compose & Sending

| ID | Thunderbird for Android feature (source ref) | Chariox Mail design | Phase | Cell |
|---|---|---|---|---|
| CMP-01 | Rich HTML & plain-text compose + toggle (`SendingMailSettingsId.MESSAGE_FORMAT`) | Clean rich-text editor (bold, italic, underline, lists, links, quote) + plain-text mode; sends `multipart/alternative` when HTML | M1 (plain), M3 (rich) | `mail/M1-SEND`, `mail/M3-PARITY` |
| CMP-02 | From identity picker, To / CC / BCC + always-show CC/BCC (`SendingMailSettingsId.ALWAYS_SHOW_CC_BCC`) | Address chip inputs with recipient autocomplete from synced correspondents; From identity dropdown; always-show CC/BCC toggle | M1 (To/CC/BCC), M3 (identities + autocomplete) | `mail/M1-SEND`, `mail/M3-PARITY` |
| CMP-03 | Quoted reply: style (prefix/header), quote on reply, reply above/below quote, strip signature (`SendingMailSettingsId.REPLY_QUOTING_STYLE`, `QUOTE_MESSAGE_WHEN_REPLYING`, `REPLY_AFTER_QUOTED_TEXT`, `STRIP_SIGNATURE_ON_REPLY`, `QUOTED_TEXT_PREFIX`) | Full quoting controls matching TfA; sets `In-Reply-To` and `References` headers accurately for threading | M1 (threading + basic quote), M3 (all options) | `mail/M1-SEND`, `mail/M3-PARITY` |
| CMP-04 | Attachments & inline images (`message_compose_option.xml:add_attachment`, `message_attachment_option.xml`) | File picker + drag-and-drop attachments + pasted inline images (`cid:`), size display, remove before send | M1 (file attach), M3 (inline + drag/drop) | `mail/M1-SEND`, `mail/M3-PARITY` |
| CMP-05 | Save draft, auto-save draft, discard draft (`message_compose_option.xml:save`, `discard`) | Local SQLite auto-save + IMAP `APPEND` to Drafts folder (with previous draft cleanup); survives reload/restart via `chariox.view.beforeUpdate` + SQLite | M1 | `mail/M1-OFFLINE`, `mail/M1-EVENT-AGENT` |
| CMP-06 | Upload sent messages to Sent folder (`SendingMailSettingsId.UPLOAD_SENT_MESSAGES`) | IMAP `APPEND` to Sent folder after SMTP success (skip when provider auto-saves, e.g. Gmail, configurable per account) | M1 | `mail/M1-SEND` |
| CMP-07 | Offline compose & Outbox queue (`message_list_option_menu.xml:send_messages`) | Messages sent while offline persist in local SQLite Outbox; automatic flush on reconnect and across kernel restart; manual "Send queued" trigger | M1, M4 | `mail/M1-OFFLINE`, `mail/M4-PHONE` |
| CMP-08 | Request read receipt (`message_compose_option.xml:read_receipt`, `SendingMailSettingsId.READ_RECEIPT`) | Sets `Disposition-Notification-To` header when toggled per message or enabled by default | M3 | `mail/M3-PARITY` |
| CMP-09 | Send later / scheduled send | Local kernel `schedule` wake + Outbox `send_after_ms` when user picks a future send time; editable/cancellable in Outbox until due | M3 | `mail/M3-PARITY` |

## 6. Search

| ID | Thunderbird for Android feature (source ref) | Chariox Mail design | Phase | Cell |
|---|---|---|---|---|
| SRC-01 | Local search across current folder or all accounts (`message_list_option_menu.xml:search`, `search_everywhere`, `feature/search`) | SQLite FTS5 full-text search over subject, sender, recipients, body text, and attachment filenames across folder or all accounts | M1 (basic), M3 (FTS5 + filters) | `mail/M3-SEARCH` |
| SRC-02 | Structured search filters | Filter chips/tokens: `from:`, `to:`, `subject:`, `has:attachment`, `is:unread`, `is:starred`, `before:`, `after:`, `in:<folder>`, `account:` | M3 | `mail/M3-SEARCH` |
| SRC-03 | Server-side IMAP search + result limit (`message_list_option_menu.xml:search_remote`, `SearchSettingId.SERVER_SEARCH_LIMIT`) | "Search on server" triggers IMAP `SEARCH` (RFC 3501 / Gmail `X-GM-RAW` when available), bounded by configurable `server_search_limit` (default 50), merges results into list | M3 | `mail/M3-SEARCH` |

## 7. Notifications

| ID | Thunderbird for Android feature (source ref) | Chariox Mail design | Phase | Cell |
|---|---|---|---|---|
| NTF-01 | Per-account & per-folder new-mail notifications (`account_settings.xml:account_notify`, `folder_settings_preferences.xml:folder_settings_notifications`) | Mail App emits typed `mail.received` App event -> Chariox Notification Center (`SubscribePerson` / `CreateAgentTrigger`) with source options (`account`, `folder`, `from_domain`, `is_important`) | M1 (event), M4 (full UX) | `mail/M1-EVENT-AGENT`, `mail/M4-PHONE` |
| NTF-02 | Notification actions: Reply, Mark as Read, Archive, Delete, Mark as Spam (`NotificationAction.kt`, `general_settings.xml:notification_actions_settings`) | Action buttons on mail notification cards/push notifications invoking Mail App actions (`mail.archive`, `mail.delete`, `mail.flag`, `mail.move`, quick-open reply) | M4 | `mail/M4-PHONE` |
| NTF-03 | Notification grouping & summary delete (`NotificationGroup.kt`, `general_settings.xml:notification_summary_delete`) | Grouped per account in Notification Center and mobile notifications; optional batch action on group | M4 | `mail/M4-PHONE` |
| NTF-04 | Quiet hours (`general_settings.xml:quiet_time_*`) | Per-user quiet hours window (`starts`, `ends`, `disable_notifications_during_quiet_time`) suppressing sound/push while still delivering to Inbox | M4 | `mail/M4-PHONE` |
| NTF-05 | Notify self / contacts only / lock-screen visibility / contact picture (`account_settings.xml:account_notify_self`, `account_notify_contacts_mail_only`, `general_settings.xml:lock_screen_notification_visibility`, `notification_show_contact_picture`) | Notification filter rules (skip self-sent, known-correspondents-only) and preview privacy (full / sender+subject / hidden) | M4 | `mail/M4-PHONE` |
| NTF-06 | Auth error / certificate error / missing Sent folder notifications (`AuthenticationErrorNotification.kt`, `CertificateErrorNotification.kt`, `SentFolderNotFoundNotification.kt`) | In-app Mail status banners/dialogs with clear guidance (zero raw error strings), plus existing registered `Question` card during agent-driven setup (no unregistered runtime card types) | M2 | `mail/M2-BLOCKED` |

## 8. Privacy, Security & Appearance

| ID | Thunderbird for Android feature (source ref) | Chariox Mail design | Phase | Cell |
|---|---|---|---|---|
| PRV-01 | Hide User-Agent header (`general_settings.xml:privacy_hide_useragent`) | Enabled by default: omit `User-Agent` / `X-Mailer` on outbound SMTP messages; configurable in Privacy settings | M1 (default), M3 (UI) | `mail/M1-SEND`, `mail/M3-PARITY` |
| PRV-02 | Hide local timezone in Date header (`general_settings.xml:privacy_hide_timezone`) | Optional toggle to emit UTC (`+0000`) `Date:` header on outbound messages | M3 | `mail/M3-PARITY` |
| PRV-03 | Zero secret leakage (Chariox invariant) | All OAuth refresh tokens and app passwords live exclusively in Chariox Encrypted Vault; kernel injects credentials on TLS stream; zero secrets in logs, SQLite, transcripts, or model context | M1 | `mail/M1-SECRETS` |
| PRV-04 | OpenPGP encryption/signing & Autocrypt (`account_settings.xml:openpgp`, `legacy/crypto-openpgp`) | Deferred to Post-v1 (decision recorded in `docs/MAIL.md` under "Decisions taken for Miguel"; TfA depends on Android's OpenKeychain IPC) | Post-v1 | — |
| APP-01 | Light / Dark / System theme (`general_settings.xml:theme`) | Inherits Chariox new-shell skin tokens (`apps/web/src/styles/tokens/*`) cleanly in Light and Dark at DPR 1 and DPR 2 | M3 | `mail/M3-PARITY` |
| APP-02 | Font size scale (`general_settings.xml:font_size` — list, reader, compose) | Font size preference (Compact / Default / Large / X-Large + reader content zoom 50%–200%) wired to CSS custom properties | M3 | `mail/M3-PARITY` |
| APP-03 | Animations preference (`general_settings.xml:animations`) | Respects `prefers-reduced-motion` plus explicit toggle | M3 | `mail/M3-PARITY` |

## 9. Offline & Chariox-Native Agent Capabilities

| ID | Feature | Chariox Mail design | Phase | Cell |
|---|---|---|---|---|
| OFF-01 | Offline reading of cached threads, bodies, and opened attachments | SQLite local cache in App `data/` serves list, threads, and cached bodies/attachments immediately when disconnected | M1, M4 | `mail/M1-OFFLINE`, `mail/M4-PHONE` |
| OFF-02 | Offline flag/move/archive/delete queue | Local optimistic state + pending IMAP operation journal in SQLite, replayed in order on reconnect | M4 | `mail/M4-PHONE` |
| AGT-01 | Agent-driven account onboarding | Agent runs autoconfig, opens provider sign-in in kernel browser, raises live browser cards (`popup_browser_region` / `owner_handoff_*`) only for 2FA/CAPTCHA/consent, stores secret in Vault, and owner authorizes binding via `app_binding_permission` | M1, M2 | `mail/M1-ADD-APPPW`, `mail/M2-MS-OAUTH`, `mail/M2-YAHOO-OAUTH`, `mail/M2-GMAIL-OAUTH`, `mail/M2-GMAIL-APPPW` |
| AGT-02 | Signed UI/Agent actions (`mail.accounts`, `mail.search`, `mail.read`, `mail.draft`, `mail.send`, `mail.move`, `mail.flag`, `mail.label`, `mail.archive`, `mail.delete`, `mail.delete_permanent`, `mail.unsubscribe`) | Declared in `schemas/ui-actions.json` (Apps v2 §8/§9); recoverable writes logged in Room transcript with Undo; `mail.delete_permanent` is a separate `person_confirmed` action (preserving `/sudo` consent) | M1, M5 | `mail/M1-EVENT-AGENT`, `mail/M5-SEND-PERM` |
| AGT-03 | Standing rules & triage view | Kernel notification triggers (`CreateAgentTrigger` on `mail.received`) survive restarts; triage view surfaces agent drafts/actions with one-click Undo or Send | M5 | `mail/M5-RULES` |
| AGT-04 | Per-account send permission gate & `/sudo` consent | `mail_send` is `person_confirmed` (`app_view_confirmation`) pinned to full immutable envelope (incl. Bcc) + body + attachment digests with full-input inspection (`InspectAppConfirmationInput`); runs without a new card only under owner `GrantAppStanding(send_message, account)` or live `/sudo` (`APP-CONFIRM-01`); outbound state, partial-recipient tracking, and `uncertain` recovery live in the trusted Mail App's SQLite Outbox (`nodemailer` over `BrokerSocket`) | M1 (card + outbox), M5 (standing + `/sudo`) | `mail/M1-SEND`, `mail/M1-OFFLINE`, `mail/M5-SEND-PERM` |

## 10. Explicit Non-Goals / Platform-Only Exclusions from Thunderbird for Android

These items exist in `thunderbird-android` source strictly due to Android OS mechanics or Mozilla/K-9 organizational features and are intentionally excluded from Chariox Mail:

- **S/MIME**: Not implemented in Thunderbird for Android; excluded per plan.
- **Android home-screen widgets & app shortcuts** (`feature/widget/*`): Android launcher specific; Chariox dock badge + Notification Center serve this role.
- **Android volume-key navigation & incognito keyboard IME hint** (`volume_navigation`, `privacy_incognito_keyboard`): Android hardware/IME specific; keyboard shortcuts (`j`/`k`, `e`, `r`, `#`) cover desktop navigation.
- **Android notification LED color & vibration pattern XMLs** (`notification_light`, `account_combined_vibration`, `notification_channels`): Web/PWA & Chariox Notification Center use OS-managed notification presentation and quiet hours.
- **Mozilla Glean telemetry, Google Play funding/donations, Thundermail-specific branding, QR-code desktop-to-Android migration** (`feature/telemetry`, `feature/funding`, `feature/thundermail`, `feature/migration/qrcode`): Mozilla-specific.
- **POP3**: Excluded; modern providers use IMAP + SMTP (all services in plan §2 support IMAP/SMTP).
- **K-9 legacy debug flags & secret debug screen** (`debug_preferences`, `remote_feature_flag`): Replaced by standard Chariox App logs and dev push.
