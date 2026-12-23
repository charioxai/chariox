// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared iOS-style Contacts view (row 1145): renders identically as the Contacts tab inside the
// Phone app and as the standalone Contacts app, backed by the kernel Contacts service (`Device.Contacts`).
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  CONTACT_INDEX_LETTERS,
  contactDisplayName,
  filterContacts,
  groupContactsForIos,
  type ContactDetail,
  type ContactDraft,
  type ContactImportPreview,
  type ContactImportResult,
  type ContactImportSource,
  type ContactSummary,
} from "@chariox/terminal-domain/contacts"
import { formatDialNumber } from "@chariox/terminal-domain/phone"
import { useAction } from "../../data/use-action.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import type { ContactsDataState } from "../../data/use-contacts-client.js"
import { Icon } from "../../icon.js"
import { saveBlob } from "../files/save-blob.js"
import { ContactAvatar } from "./contact-avatar.js"
import { ContactDetailView } from "./contact-detail.js"
import { ContactEditorView } from "./contact-editor.js"
import { ContactImportPreviewView } from "./contact-import-preview.js"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import { contactsProgramStyles } from "./contacts-styles.js"

warmHeadStyle("contacts-program", contactsProgramStyles)

type ActiveScreen =
  | { readonly kind: "list" }
  | { readonly kind: "detail"; readonly contactId: string }
  | { readonly kind: "create"; readonly defaultMyCard: boolean }
  | { readonly kind: "edit"; readonly contact: ContactDetail }
  | {
    readonly kind: "import-preview"
    readonly source: ContactImportSource
    readonly sourceLabel: string
    readonly preview: ContactImportPreview
  }

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

function safeVcardFilename(label: string): string {
  const cleaned = label.trim().toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "")
  return `${cleaned || "contact"}.vcf`
}

export interface ContactsViewProps {
  readonly data: ContactsDataState
  readonly mode: "standalone" | "phone-tab"
  /** Optional external search toggle controlled by Phone's bottom floating Search button. */
  readonly searchOpen?: boolean
  readonly onSearchOpenChange?: (open: boolean) => void
  readonly onCall?: (number: string) => void
  readonly onMessage?: (number: string) => void
  /** Optional `.vcf` path opened from Files: previews it immediately for import. */
  readonly initialDetailId?: string
  readonly initialImportPath?: string | null
  readonly onInitialImportHandled?: () => void
  readonly externalBusy?: boolean
  /** Optional back action for top-left circular button on standalone/phone list. */
  readonly onBack?: () => void
}

export const ContactsView = memo(function ContactsView({
  data,
  mode,
  searchOpen: controlledSearchOpen,
  onSearchOpenChange,
  onCall,
  onMessage,
  initialDetailId,
  initialImportPath,
  onInitialImportHandled,
  externalBusy = false,
  onBack,
}: ContactsViewProps) {
  useHeadStyle("contacts-program", contactsProgramStyles)
  const listRootRef = useRef<HTMLDivElement>(null)
  const [screen, setScreen] = useState<ActiveScreen>(initialDetailId
    ? { kind: "detail", contactId: initialDetailId }
    : { kind: "list" })
  useFastTouchTap(
    listRootRef,
    screen.kind === "list",
    ".contacts-row, .contacts-favorite-chip, .contacts-mycard-btn, [data-action='contacts-list-back'], [data-action='contacts-create'], [data-action='contacts-open-search']",
    ".contacts-scroll, .contacts-favorites-row",
  )
  const leaveDetail = () => {
    if (initialDetailId && onBack) onBack()
    else setScreen({ kind: "list" })
  }
  const [uncontrolledSearchOpen, setUncontrolledSearchOpen] = useState(false)
  const searchOpen = controlledSearchOpen ?? uncontrolledSearchOpen
  const setSearchOpen = (open: boolean) => {
    setUncontrolledSearchOpen(open)
    onSearchOpenChange?.(open)
  }

  const [query, setQuery] = useState("")
  const [menuOpen, setMenuOpen] = useState(false)
  const [detailCache, setDetailCache] = useState<ContactDetail | null>(null)
  const [detailLoadedId, setDetailLoadedId] = useState<string | null>(null)
  const [detailLoading, setDetailLoading] = useState(false)
  const [detailError, setDetailError] = useState<string | null>(null)
  const [actionError, setActionError] = useState<string | null>(null)
  const [lastImport, setLastImport] = useState<ContactImportResult | null>(null)

  const scrollRef = useRef<HTMLDivElement | null>(null)
  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const searchInputRef = useRef<HTMLInputElement | null>(null)
  const menuRef = useRef<HTMLDivElement | null>(null)
  const handledImportPathRef = useRef<string | null>(null)
  const detailRequestSeqRef = useRef(0)

  const mutation = useAction("contacts.action", async (run: () => Promise<void>) => {
    setActionError(null)
    try {
      await run()
    } catch (err) {
      setActionError(errorMessage(err))
      throw err
    }
  })
  const busy = mutation.busy || externalBusy

  // Focus search field whenever search opens.
  useEffect(() => {
    if (searchOpen && screen.kind === "list") {
      searchInputRef.current?.focus()
    }
  }, [searchOpen, screen.kind])

  // Close overflow menu on outside click or Escape.
  useEffect(() => {
    if (!menuOpen) return
    const onPointerDown = (event: PointerEvent) => {
      if (!menuRef.current?.contains(event.target as Node)) setMenuOpen(false)
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setMenuOpen(false)
    }
    document.addEventListener("pointerdown", onPointerDown, { passive: true })
    document.addEventListener("keydown", onKeyDown)
    return () => {
      document.removeEventListener("pointerdown", onPointerDown)
      document.removeEventListener("keydown", onKeyDown)
    }
  }, [menuOpen])

  // Open a `.vcf` path handed off from Files straight into the kernel's import preview.
  useEffect(() => {
    if (!initialImportPath || !data.client || handledImportPathRef.current === initialImportPath) return
    handledImportPathRef.current = initialImportPath
    onInitialImportHandled?.()
    const source: ContactImportSource = { path: initialImportPath }
    const filename = initialImportPath.split("/").pop() || initialImportPath
    void mutation.run(async () => {
      const preview = await data.previewImport(source)
      setScreen({ kind: "import-preview", source, sourceLabel: filename, preview })
    }).catch(() => undefined)
  }, [initialImportPath, data, mutation, onInitialImportHandled])

  // Load full ContactDetail (including `note`) whenever Detail opens or retries.
  // Replacement edits (Edit, Favourite, My Card) stay disabled until this read succeeds so
  // an incomplete summary (which omits `note`) can never overwrite a saved note on the kernel.
  const loadDetail = useCallback((contactId: string) => {
    const seq = ++detailRequestSeqRef.current
    setDetailLoading(true)
    setDetailError(null)
    void data.getDetail(contactId).then(
      full => {
        if (detailRequestSeqRef.current !== seq) return
        setDetailCache(full)
        setDetailLoadedId(full.id)
        setDetailLoading(false)
      },
      err => {
        if (detailRequestSeqRef.current !== seq) return
        setDetailLoading(false)
        setDetailError(errorMessage(err))
      },
    )
  }, [data])

  const pendingInitialDetail = useRef(initialDetailId)
  useEffect(() => {
    if (!pendingInitialDetail.current || !data.client) return
    loadDetail(pendingInitialDetail.current)
    pendingInitialDetail.current = undefined
  }, [data.client, loadDetail])

  const openDetail = useCallback((summary: ContactSummary) => {
    setActionError(null)
    setMenuOpen(false)
    setDetailCache(summary)
    setDetailLoadedId(null)
    setScreen({ kind: "detail", contactId: summary.id })
    loadDetail(summary.id)
  }, [loadDetail])

  const filtered = useMemo(() => filterContacts(data.contacts, query), [data.contacts, query])
  const grouped = useMemo(() => groupContactsForIos(filtered), [filtered])
  const allGrouped = useMemo(() => groupContactsForIos(data.contacts), [data.contacts])
  const isSearching = query.trim().length > 0

  const jumpToLetter = useCallback((letter: string) => {
    const container = scrollRef.current
    if (!container) return
    const target = container.querySelector<HTMLElement>(`[data-contact-section="${letter}"]`)
    if (!target) return
    if (typeof target.scrollIntoView === "function") {
      target.scrollIntoView({ block: "start" })
    } else {
      container.scrollTop = target.offsetTop
    }
  }, [])

  const handleIndexScrub = useCallback((clientY: number, rail: HTMLElement) => {
    const rect = rail.getBoundingClientRect()
    if (rect.height <= 0) return
    const ratio = Math.max(0, Math.min(0.999, (clientY - rect.top) / rect.height))
    const idx = Math.floor(ratio * CONTACT_INDEX_LETTERS.length)
    const letter = CONTACT_INDEX_LETTERS[idx]
    if (letter) jumpToLetter(letter)
  }, [jumpToLetter])

  const handleSaveNew = (draft: ContactDraft) => {
    void mutation.run(async () => {
      const created = await data.createContact(draft)
      setDetailCache(created)
      setDetailLoadedId(created.id)
      setDetailError(null)
      setScreen({ kind: "detail", contactId: created.id })
    }).catch(() => undefined)
  }

  const handleSaveEdit = (id: string, draft: ContactDraft) => {
    void mutation.run(async () => {
      const updated = await data.updateContact(id, draft)
      setDetailCache(updated)
      setDetailLoadedId(updated.id)
      setDetailError(null)
      setScreen({ kind: "detail", contactId: updated.id })
    }).catch(() => undefined)
  }

  const handleToggleFavorite = (contact: ContactDetail) => {
    if (detailLoading || detailLoadedId !== contact.id) return
    void mutation.run(async () => {
      const updated = await data.updateContact(contact.id, {
        name: contact.name,
        phones: contact.phones,
        emails: contact.emails,
        note: contact.note,
        organization: contact.organization,
        favorite: !contact.favorite,
        is_me: contact.is_me,
      })
      setDetailCache(updated)
      setDetailLoadedId(updated.id)
    }).catch(() => undefined)
  }

  const handleToggleMyCard = (contact: ContactDetail) => {
    if (detailLoading || detailLoadedId !== contact.id) return
    void mutation.run(async () => {
      const updated = await data.updateContact(contact.id, {
        name: contact.name,
        phones: contact.phones,
        emails: contact.emails,
        note: contact.note,
        organization: contact.organization,
        favorite: contact.favorite,
        is_me: !contact.is_me,
      })
      setDetailCache(updated)
      setDetailLoadedId(updated.id)
    }).catch(() => undefined)
  }

  const handleDelete = (id: string) => {
    void mutation.run(async () => {
      await data.deleteContact(id)
      setDetailCache(null)
      setDetailLoadedId(null)
      setDetailError(null)
      leaveDetail()
    }).catch(() => undefined)
  }

  const handleFileChosen = async (file: File) => {
    const text = await file.text()
    const source: ContactImportSource = { vcard_text: text }
    void mutation.run(async () => {
      const preview = await data.previewImport(source)
      setScreen({ kind: "import-preview", source, sourceLabel: file.name, preview })
    }).catch(() => undefined)
  }

  const handleConfirmImport = (source: ContactImportSource) => {
    void mutation.run(async () => {
      const result = await data.importVcard(source)
      setLastImport(result)
      setScreen({ kind: "list" })
    }).catch(() => undefined)
  }

  const handleUndoImport = () => {
    if (!lastImport) return
    const batchId = lastImport.batch_id
    void mutation.run(async () => {
      await data.undoImport(batchId)
      setLastImport(null)
    }).catch(() => undefined)
  }

  const handleExport = (ids?: readonly string[], filename = "contacts.vcf") => {
    setMenuOpen(false)
    void mutation.run(async () => {
      const exported = await data.exportVcard(ids)
      saveBlob(new Blob([exported.vcard_text], { type: "text/vcard;charset=utf-8" }), filename)
    }).catch(() => undefined)
  }

  if (screen.kind === "detail") {
    const summary = data.contacts.find(c => c.id === screen.contactId)
    const activeContact: ContactDetail | null =
      detailCache && detailCache.id === screen.contactId
        ? { ...detailCache, ...(summary ?? {}) }
        : summary ?? null
    if (!activeContact) {
      return (
        <div className="contacts-root" data-contacts-view data-mode={mode}>
          <div className="contacts-empty-box">
            <p>This contact is no longer in the address book.</p>
            <button type="button" className="contacts-pill-btn" onClick={leaveDetail}>
              {initialDetailId ? "Back to Recents" : "Back to Contacts"}
            </button>
          </div>
        </div>
      )
    }
    const detailReady = !detailLoading && detailLoadedId === activeContact.id
    return (
      <div className="contacts-root" data-contacts-view data-mode={mode}>
        {detailError ? (
          <div className="contacts-notice" data-tone="danger" role="alert" data-contacts-detail-error>
            <span>{detailError}</span>
            <button
              type="button"
              className="contacts-pill-btn"
              data-action="contact-detail-retry"
              disabled={detailLoading}
              onClick={() => loadDetail(activeContact.id)}
            >
              Retry
            </button>
          </div>
        ) : null}
        {actionError ? (
          <div className="contacts-notice" data-tone="danger" role="alert">
            <span>{actionError}</span>
            <button type="button" className="contacts-pill-btn" onClick={() => setActionError(null)}>Dismiss</button>
          </div>
        ) : null}
        <ContactDetailView
          contact={activeContact}
          detailReady={detailReady}
          busy={busy}
          onBack={leaveDetail}
          backLabel={initialDetailId ? "Back to Recents" : "Back to Contacts"}
          onEdit={() => {
            if (!detailReady) return
            setScreen({ kind: "edit", contact: activeContact })
          }}
          onCall={onCall}
          onMessage={onMessage}
          onToggleFavorite={() => handleToggleFavorite(activeContact)}
          onToggleMyCard={() => handleToggleMyCard(activeContact)}
          onExportSingle={() => handleExport([activeContact.id], safeVcardFilename(contactDisplayName(activeContact)))}
          onDelete={() => handleDelete(activeContact.id)}
        />
      </div>
    )
  }

  if (screen.kind === "create" || screen.kind === "edit") {
    return (
      <div className="contacts-root" data-contacts-view data-mode={mode}>
        {actionError ? (
          <div className="contacts-notice" data-tone="danger" role="alert">
            <span>{actionError}</span>
            <button type="button" className="contacts-pill-btn" onClick={() => setActionError(null)}>Dismiss</button>
          </div>
        ) : null}
        <ContactEditorView
          initial={screen.kind === "edit" ? screen.contact : null}
          defaultMyCard={screen.kind === "create" ? screen.defaultMyCard : false}
          busy={busy}
          onCancel={() =>
            setScreen(screen.kind === "edit" ? { kind: "detail", contactId: screen.contact.id } : { kind: "list" })
          }
          onSave={draft =>
            screen.kind === "edit" ? handleSaveEdit(screen.contact.id, draft) : handleSaveNew(draft)
          }
        />
      </div>
    )
  }

  if (screen.kind === "import-preview") {
    return (
      <div className="contacts-root" data-contacts-view data-mode={mode}>
        {actionError ? (
          <div className="contacts-notice" data-tone="danger" role="alert">
            <span>{actionError}</span>
            <button type="button" className="contacts-pill-btn" onClick={() => setActionError(null)}>Dismiss</button>
          </div>
        ) : null}
        <ContactImportPreviewView
          sourceLabel={screen.sourceLabel}
          preview={screen.preview}
          busy={busy}
          onCancel={() => setScreen({ kind: "list" })}
          onConfirm={() => handleConfirmImport(screen.source)}
        />
      </div>
    )
  }

  const myCard = allGrouped.myCard

  return (
    <div ref={listRootRef} className="contacts-root" data-contacts-view data-phone-contacts data-mode={mode}>

      <input
        ref={fileInputRef}
        type="file"
        accept=".vcf,text/vcard,text/x-vcard"
        hidden
        data-contacts-import-input
        onChange={event => {
          const file = event.target.files?.[0]
          event.target.value = ""
          if (file) void handleFileChosen(file)
        }}
      />

      <header className="contacts-header">
        <div className="contacts-header-left">
          {onBack ? (
            <button
              type="button"
              className="contacts-circle-btn"
              data-action="contacts-list-back"
              aria-label="Back"
              onClick={onBack}
            >
              <Icon name="chevron" className="contacts-back-icon" />
            </button>
          ) : (
            <div ref={menuRef} className="contacts-menu-anchor">
              <button
                type="button"
                className="contacts-circle-btn"
                data-action="contacts-menu"
                aria-label="Contacts actions"
                aria-haspopup="menu"
                aria-expanded={menuOpen}
                onClick={() => setMenuOpen(open => !open)}
              >
                <Icon name="more-vertical" />
              </button>
              {menuOpen ? (
                <div className="contacts-menu-popover" role="menu" aria-label="Contacts actions">
                  <button
                    type="button"
                    role="menuitem"
                    className="contacts-menu-item"
                    data-action="contacts-import"
                    disabled={busy || !data.client}
                    onClick={() => {
                      setMenuOpen(false)
                      fileInputRef.current?.click()
                    }}
                  >
                    <Icon name="upload" />
                    <span>Import…</span>
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="contacts-menu-item"
                    data-action="contacts-export"
                    disabled={busy || !data.client || data.contacts.length === 0}
                    onClick={() => handleExport(undefined, "contacts.vcf")}
                  >
                    <Icon name="download" />
                    <span>Export… (.vcf)</span>
                  </button>
                </div>
              ) : null}
            </div>
          )}
        </div>

        <h2 className="contacts-header-title">Contacts</h2>

        <div className="contacts-header-right">
          {onBack ? (
            <div ref={menuRef} className="contacts-menu-anchor">
              <button
                type="button"
                className="contacts-circle-btn"
                data-action="contacts-menu"
                aria-label="Contacts actions"
                aria-haspopup="menu"
                aria-expanded={menuOpen}
                onClick={() => setMenuOpen(open => !open)}
              >
                <Icon name="more-vertical" />
              </button>
              {menuOpen ? (
                <div className="contacts-menu-popover" role="menu" aria-label="Contacts actions">
                  <button
                    type="button"
                    role="menuitem"
                    className="contacts-menu-item"
                    data-action="contacts-import"
                    disabled={busy || !data.client}
                    onClick={() => {
                      setMenuOpen(false)
                      fileInputRef.current?.click()
                    }}
                  >
                    <Icon name="upload" />
                    <span>Import…</span>
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="contacts-menu-item"
                    data-action="contacts-export"
                    disabled={busy || !data.client || data.contacts.length === 0}
                    onClick={() => handleExport(undefined, "contacts.vcf")}
                  >
                    <Icon name="download" />
                    <span>Export… (.vcf)</span>
                  </button>
                </div>
              ) : null}
            </div>
          ) : null}
          <button
            type="button"
            className="contacts-circle-btn"
            data-action="contacts-create"
            aria-label="New Contact"
            disabled={busy || !data.client}
            onClick={() => {
              setActionError(null)
              setScreen({ kind: "create", defaultMyCard: false })
            }}
          >
            <Icon name="plus" />
          </button>
        </div>
      </header>

      {actionError ? (
        <div className="contacts-notice" data-tone="danger" role="alert" data-contacts-error>
          <span>{actionError}</span>
          <button type="button" className="contacts-pill-btn" onClick={() => setActionError(null)}>Dismiss</button>
        </div>
      ) : null}

      {lastImport ? (
        <div className="contacts-notice" role="status" data-contacts-undo-banner>
          <span>
            Imported {lastImport.created} new{lastImport.merged > 0 ? `, ${lastImport.merged} merged` : ""}.
          </span>
          <div className="contacts-notice-actions">
            <button
              type="button"
              className="contacts-pill-btn"
              data-action="contacts-undo-import"
              data-primary="true"
              disabled={busy}
              onClick={handleUndoImport}
            >
              Undo
            </button>
            <button
              type="button"
              className="contacts-circle-btn"
              aria-label="Dismiss"
              onClick={() => setLastImport(null)}
            >
              <Icon name="close" />
            </button>
          </div>
        </div>
      ) : null}

      {searchOpen ? (
        <div className="contacts-search-bar" data-contacts-search-bar>
          <div className="contacts-search-field">
            <Icon name="search" />
            <input
              ref={searchInputRef}
              type="search"
              className="contacts-search-input"
              aria-label="Search contacts"
              placeholder="Search"
              value={query}
              onChange={event => setQuery(event.target.value)}
            />
            {query ? (
              <button
                type="button"
                className="contacts-search-clear"
                aria-label="Clear search"
                onClick={() => setQuery("")}
              >
                <Icon name="close" />
              </button>
            ) : null}
          </div>
          <button
            type="button"
            className="contacts-pill-btn"
            data-action="contacts-search-cancel"
            onClick={() => {
              setQuery("")
              setSearchOpen(false)
            }}
          >
            Cancel
          </button>
        </div>
      ) : null}

      <div className="contacts-list-wrap">
        <div ref={scrollRef} className="contacts-scroll" data-contacts-scroll>
          {!isSearching ? (
            <button
              type="button"
              className="contacts-mycard-btn"
              data-contacts-mycard={myCard ? myCard.id : "empty"}
              disabled={!data.client}
              onClick={() => {
                if (myCard) openDetail(myCard)
                else setScreen({ kind: "create", defaultMyCard: true })
              }}
            >
              <ContactAvatar
                contact={myCard ?? { name: "Me", phones: [], emails: [] }}
                size="md"
              />
              <span className="contacts-mycard-copy">
                <span className="contacts-mycard-name">
                  {myCard ? contactDisplayName(myCard) : "Set Up My Card"}
                </span>
                <span className="contacts-mycard-sub">My Card</span>
              </span>
            </button>
          ) : null}

          {!isSearching && grouped.favorites.length > 0 ? (
            <section className="contacts-favorites-strip" aria-label="Favourites" data-contacts-favorites>
              <div className="contacts-section-letter">Favourites</div>
              <div className="contacts-favorites-row">
                {grouped.favorites.map(contact => (
                  <button
                    key={contact.id}
                    type="button"
                    className="contacts-favorite-chip"
                    data-contact-favorite={contact.id}
                    onClick={() => openDetail(contact)}
                  >
                    <ContactAvatar contact={contact} size="xs" />
                    <span>{contactDisplayName(contact)}</span>
                  </button>
                ))}
              </div>
            </section>
          ) : null}

          {data.unavailable && data.contacts.length === 0 ? (
            <div className="contacts-empty-box" data-phone-contacts-unavailable>
              <p>{data.unavailable}</p>
            </div>
          ) : data.loading && data.contacts.length === 0 ? (
            <div className="contacts-empty-box">
              <p>Loading contacts…</p>
            </div>
          ) : grouped.sections.length === 0 ? (
            <div className="contacts-empty-box" data-phone-contacts-empty>
              <p>{isSearching ? "No matching contacts." : "No contacts yet."}</p>
              {!isSearching && data.client ? (
                <button
                  type="button"
                  className="contacts-pill-btn"
                  data-action="contacts-empty-import"
                  onClick={() => fileInputRef.current?.click()}
                >
                  Import from iPhone or Android (.vcf)
                </button>
              ) : null}
            </div>
          ) : (
            <div role="list" aria-label="Contacts">
              {grouped.sections.map(section => (
                <section
                  key={section.letter}
                  className="contacts-section"
                  data-contact-section={section.letter}
                  aria-label={section.letter}
                >
                  <div className="contacts-section-letter">{section.letter}</div>
                  {section.contacts.map(contact => {
                    const display = contactDisplayName(contact)
                    return (
                      <button
                        key={contact.id}
                        type="button"
                        role="listitem"
                        className="contacts-row"
                        data-phone-contact={contact.id}
                        onClick={() => openDetail(contact)}
                      >
                        <ContactAvatar contact={contact} size="sm" />
                        <span className="contacts-row-body">
                          <span className="contacts-row-name">{display}</span>
                          {isSearching && contact.phones[0] ? (
                            <span className="contacts-row-sub">{formatDialNumber(contact.phones[0].number)}</span>
                          ) : null}
                        </span>
                        {contact.favorite ? (
                          <span className="contacts-row-star" aria-label="Favourite">
                            <Icon name="star" />
                          </span>
                        ) : null}
                      </button>
                    )
                  })}
                </section>
              ))}
              <div className="contacts-count-footer" data-contacts-count>
                {filtered.length} {filtered.length === 1 ? "Contact" : "Contacts"}
              </div>
            </div>
          )}
        </div>

        {grouped.sections.length > 0 ? (
          <nav
            className="contacts-index-rail"
            aria-label="Alphabetical index"
            data-contacts-index-rail
            onPointerDown={event => {
              event.currentTarget.setPointerCapture?.(event.pointerId)
              handleIndexScrub(event.clientY, event.currentTarget)
            }}
            onPointerMove={event => {
              if (event.buttons > 0 || event.pointerType === "touch") {
                handleIndexScrub(event.clientY, event.currentTarget)
              }
            }}
          >
            {CONTACT_INDEX_LETTERS.map(letter => (
              <button
                key={letter}
                type="button"
                className="contacts-index-btn"
                data-index-letter={letter}
                data-has-items={grouped.availableLetters.has(letter) ? "true" : "false"}
                aria-label={`Jump to ${letter}`}
                onClick={() => jumpToLetter(letter)}
              >
                {letter}
              </button>
            ))}
          </nav>
        ) : null}
      </div>

      {mode === "standalone" && !searchOpen ? (
        <button
          type="button"
          className="contacts-standalone-search-fab"
          data-action="contacts-open-search"
          aria-label="Search contacts"
          onClick={() => setSearchOpen(true)}
        >
          <Icon name="search" />
        </button>
      ) : null}
    </div>
  )
})
