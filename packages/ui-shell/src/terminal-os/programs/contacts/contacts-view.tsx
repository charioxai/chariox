// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared iOS-style Contacts view (row 1145): renders identically as the Contacts tab inside the
// Phone app and as the standalone Contacts app, over the person's contacts (`PersonContacts`).
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  CONTACT_INDEX_LETTERS,
  contactDisplayName,
  filterContacts,
  groupContactsForIos,
  type Contact,
  type ContactDraft,
  type ContactImportPreview,
  type ContactImportResult,
  type ContactImportSource,
  type ContactPair,
} from "@chariox/terminal-domain/contacts"
import { formatDialNumber } from "@chariox/terminal-domain/phone"
import { useAction } from "../../data/use-action.js"
import { useOutsidePressDismiss } from "../../dismiss-gesture.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { useContactPairs, type ContactsDataState } from "../../data/use-contacts-client.js"
import { ContactPhotosContext } from "../../data/use-contact-photo.js"
import { Icon } from "../../icon.js"
import { saveBlob } from "../files/save-blob.js"
import { ContactAvatar } from "./contact-avatar.js"
import { ContactBookNotice } from "./contact-book-notice.js"
import { ContactDetailView } from "./contact-detail.js"
import { ContactEditorView } from "./contact-editor.js"
import { ContactImportPreviewView } from "./contact-import-preview.js"
import { ContactPairsView } from "./contact-pairs.js"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import { contactsProgramStyles } from "./contacts-styles.js"

warmHeadStyle("contacts-program", contactsProgramStyles)

type ActiveScreen =
  | { readonly kind: "list" }
  /** `last` is the contact as the person last saw it, shown while the list is read again. */
  | { readonly kind: "detail"; readonly contactId: string; readonly last?: Contact }
  | { readonly kind: "pairs" }
  | { readonly kind: "create"; readonly defaultMyCard: boolean }
  | { readonly kind: "edit"; readonly contact: Contact }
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

/** The view inside the photos of its machine's contacts. */
export const ContactsView = memo(function ContactsView(props: ContactsViewProps) {
  return (
    <ContactPhotosContext.Provider value={props.data.photos}>
      <ContactsScreens {...props} />
    </ContactPhotosContext.Provider>
  )
})

const ContactsScreens = memo(function ContactsScreens({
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
  const [actionError, setActionError] = useState<string | null>(null)
  const [lastImport, setLastImport] = useState<ContactImportResult | null>(null)
  const [keptAfterUndo, setKeptAfterUndo] = useState(0)
  const [confirmPutBack, setConfirmPutBack] = useState(false)
  const pairs = useContactPairs(data)

  const scrollRef = useRef<HTMLDivElement | null>(null)
  const fileInputRef = useRef<HTMLInputElement | null>(null)
  const searchInputRef = useRef<HTMLInputElement | null>(null)
  const menuRef = useRef<HTMLDivElement | null>(null)
  const handledImportPathRef = useRef<string | null>(null)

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
  useOutsidePressDismiss(
    () => menuRef.current?.ownerDocument ?? document,
    menuOpen,
    target => Boolean(menuRef.current?.contains(target)),
    () => setMenuOpen(false),
  )
  useEffect(() => {
    if (!menuOpen) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setMenuOpen(false)
    }
    document.addEventListener("keydown", onKeyDown)
    return () => {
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

  const openDetail = useCallback((contact: Contact) => {
    setActionError(null)
    setMenuOpen(false)
    setScreen({ kind: "detail", contactId: contact.id, last: contact })
  }, [])

  const trimmedQuery = query.trim()
  const isSearching = trimmedQuery.length > 0
  const [kernelSearch, setKernelSearch] = useState<{ readonly query: string; readonly contacts: readonly Contact[] } | null>(null)
  const searchSeqRef = useRef(0)

  useEffect(() => {
    if (!trimmedQuery || !data.client?.search) {
      setKernelSearch(null)
      return
    }
    const seq = ++searchSeqRef.current
    let cancelled = false
    void data.client.search(trimmedQuery).then(
      page => {
        if (!cancelled && searchSeqRef.current === seq) {
          setKernelSearch({ query: trimmedQuery, contacts: page.contacts })
        }
      },
      () => {
        if (!cancelled && searchSeqRef.current === seq) {
          setKernelSearch(null)
        }
      },
    )
    return () => { cancelled = true }
  }, [trimmedQuery, data.client, data.contacts])

  const localFiltered = useMemo(() => filterContacts(data.contacts, query), [data.contacts, query])
  const filtered = isSearching && kernelSearch?.query === trimmedQuery ? kernelSearch.contacts : localFiltered
  const grouped = useMemo(() => groupContactsForIos(filtered), [filtered])
  const allGrouped = useMemo(() => groupContactsForIos(data.contacts), [data.contacts])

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

  const act = (run: () => Promise<void>) => { void mutation.run(run).catch(() => undefined) }

  const handleSaveNew = (draft: ContactDraft) => act(async () => openDetail(await data.createContact(draft)))

  const handleUpdate = (was: Contact, now: ContactDraft) => act(async () => openDetail(await data.updateContact(was, now)))

  const handleDelete = (id: string) => act(async () => {
    await data.deleteContact(id)
    leaveDetail()
  })

  const handleAnswerPair = (pair: ContactPair, same: boolean) => act(() => data.answerPair(pair, same))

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
    act(async () => {
      const undone = await data.undoImport(batchId)
      setLastImport(null)
      setKeptAfterUndo(undone.kept)
    })
  }

  const handleExport = (ids?: readonly string[], filename = "contacts.vcf") => {
    setMenuOpen(false)
    void mutation.run(async () => {
      const exported = await data.exportVcard(ids)
      saveBlob(new Blob([exported.vcard_text], { type: "text/vcard;charset=utf-8" }), filename)
    }).catch(() => undefined)
  }

  if (screen.kind === "detail") {
    const contact = data.contacts.find(c => c.id === screen.contactId) ?? (data.loading ? screen.last : undefined)
    if (!contact) {
      return (
        <div className="contacts-root" data-contacts-view data-mode={mode}>
          <div className="contacts-empty-box">
            <p>This contact is no longer here.</p>
            <button type="button" className="contacts-pill-btn" onClick={leaveDetail}>
              {initialDetailId ? "Back to Recents" : "Back to Contacts"}
            </button>
          </div>
        </div>
      )
    }
    return (
      <div className="contacts-root" data-contacts-view data-mode={mode}>
        {actionError ? (
          <div className="contacts-notice" data-tone="danger" role="alert">
            <span>{actionError}</span>
            <button type="button" className="contacts-pill-btn" onClick={() => setActionError(null)}>Dismiss</button>
          </div>
        ) : null}
        <ContactDetailView
          contact={contact}
          busy={busy}
          onBack={leaveDetail}
          backLabel={initialDetailId ? "Back to Recents" : "Back to Contacts"}
          onEdit={() => setScreen({ kind: "edit", contact })}
          onCall={onCall}
          onMessage={onMessage}
          onToggleFavorite={() => handleUpdate(contact, { ...contact, favorite: !contact.favorite })}
          onToggleMyCard={() => handleUpdate(contact, { ...contact, is_me: !contact.is_me })}
          onExportSingle={() => handleExport([contact.id], safeVcardFilename(contactDisplayName(contact)))}
          onDelete={() => handleDelete(contact.id)}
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
            setScreen(screen.kind === "edit" ? { kind: "detail", contactId: screen.contact.id, last: screen.contact } : { kind: "list" })
          }
          onSave={draft =>
            screen.kind === "edit" ? handleUpdate(screen.contact, draft) : handleSaveNew(draft)
          }
        />
      </div>
    )
  }

  if (screen.kind === "pairs") {
    return (
      <div className="contacts-root" data-contacts-view data-mode={mode}>
        {actionError ? (
          <div className="contacts-notice" data-tone="danger" role="alert">
            <span>{actionError}</span>
            <button type="button" className="contacts-pill-btn" onClick={() => setActionError(null)}>Dismiss</button>
          </div>
        ) : null}
        <ContactPairsView pairs={pairs} busy={busy} onBack={() => setScreen({ kind: "list" })} onAnswer={handleAnswerPair} />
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
  const menu = (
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
          {data.book?.state === "taken_over" || data.book?.state === "many_gone" ? (
            <button
              type="button"
              role="menuitem"
              className="contacts-menu-item"
              data-action="contacts-book-put-back"
              disabled={busy}
              onClick={() => {
                setMenuOpen(false)
                setConfirmPutBack(true)
              }}
            >
              <Icon name="history" />
              <span>Restore phone's address book…</span>
            </button>
          ) : data.book?.state === "put_back" ? (
            <button
              type="button"
              role="menuitem"
              className="contacts-menu-item"
              data-action="contacts-book-take-over"
              disabled={busy}
              onClick={() => {
                setMenuOpen(false)
                act(data.takeBookOver)
              }}
            >
              <Icon name="people" />
              <span>Add phone's address book</span>
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  )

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
          ) : menu}
        </div>

        <h2 className="contacts-header-title">Contacts</h2>

        <div className="contacts-header-right">
          {onBack ? menu : null}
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

      <ContactBookNotice
        book={data.book}
        busy={busy}
        onTakeOver={() => act(data.takeBookOver)}
        onAnswerGone={deleted => act(() => data.answerBookGone(deleted))}
      />

      {confirmPutBack ? (
        <div className="contacts-notice" role="alert" data-contacts-put-back-confirm>
          <span>
            This phone's address book becomes as it was before Chariox, and later changes are no longer shared with it. The contacts here stay.
          </span>
          <div className="contacts-notice-actions">
            <button type="button" className="contacts-pill-btn" disabled={busy} onClick={() => setConfirmPutBack(false)}>Cancel</button>
            <button
              type="button"
              className="contacts-pill-btn"
              data-action="contacts-book-confirm-put-back"
              data-primary="true"
              disabled={busy}
              onClick={() => act(async () => {
                await data.putBookBack()
                setConfirmPutBack(false)
              })}
            >
              Restore
            </button>
          </div>
        </div>
      ) : null}

      {keptAfterUndo > 0 ? (
        <div className="contacts-notice" role="status" data-contacts-undo-kept>
          <span>
            {keptAfterUndo === 1 ? "1 imported contact stays: it was" : `${keptAfterUndo} imported contacts stay: they were`} changed since.
          </span>
          <button type="button" className="contacts-pill-btn" onClick={() => setKeptAfterUndo(0)}>Dismiss</button>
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

      <div className="contacts-list-wrap" data-has-index-rail={grouped.sections.length > 0 ? "true" : undefined}>
        <div ref={scrollRef} className="contacts-scroll" data-contacts-scroll>
          {!isSearching && !(data.loading && data.contacts.length === 0) ? (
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

          {!isSearching && pairs.length > 0 ? (
            <button
              type="button"
              className="contacts-row"
              data-action="contacts-open-pairs"
              onClick={() => setScreen({ kind: "pairs" })}
            >
              <span className="contacts-row-body">
                <span className="contacts-row-name">
                  {pairs.length === 1 ? "1 possible duplicate" : `${pairs.length} possible duplicates`}
                </span>
              </span>
              <Icon name="chevron" />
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
            <div className="contacts-empty-box" data-deferred-loading="true">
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
