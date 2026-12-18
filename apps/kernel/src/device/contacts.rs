//! The person's address book through evolution-data-server (EDS), the store the phone's own
//! apps keep contacts in: GNOME Contacts, Calls and Chatty read the same one, so a contact added
//! here shows up there, and the other way around. EDS lives on the session bus and starts when
//! it is first asked.
//!
//! Contact data is the person's. Nothing of it is logged: unlike the other device services,
//! which write what a service said, the log here tells the name of a refusal and never its
//! text, which could quote a contact.
use super::vcard::{self, Card, Fields, Line};
use super::{error_name, log_debug, log_warn, refusal_name, timed_out, uncached, Tell};
use crate::error::DaemonError;
use crate::local::{
    Contact, ContactEmail, ContactImportAction, ContactImportPreviewItem, ContactPhone,
    ContactSummary, ContactsCommand, ContactsResult, CONTACTS_LIST_LIMIT, CONTACTS_LIST_LIMIT_MAX,
};
use futures_util::stream::{select, BoxStream};
use futures_util::StreamExt as _;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;
use tokio::io::AsyncReadExt as _;
use zbus::message::Type;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{Connection, MatchRule, Message, MessageStream};

const SOURCE: &str = "org.gnome.evolution.dataserver.Source";
/// The address book EDS keeps on the machine itself for every user. The phone's contacts app
/// saves there.
const LOCAL_BOOK: &str = "system-address-book";
/// Every contact, as EDS's own client library asks for them.
const EVERY_CONTACT: &str = r#"(contains "x-evolution-any-field" "")"#;
/// A view that tells what changes from now on, without first listing every contact.
const VIEW_FLAGS_NONE: u32 = 0;
const VIEW: &str = "org.gnome.evolution.dataserver.AddressBookView";
/// No conflict handling: the local address book has no server copy to conflict with.
const NO_FLAGS: u32 = 0;
/// Maximum vCard import payload or file size (16 MiB).
const MAX_IMPORT_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum recent import batches kept in memory for undo.
const MAX_UNDO_BATCHES: usize = 8;

/// EDS answers a failure with the name GLib gives an error it has no D-Bus name for: the
/// error's kind and its number. "Contact not found" from the address book and from its database.
const CONTACT_NOT_FOUND: [&str; 2] = [
    "org.gtk.GDBus.UnmappedGError.Quark._e_2dbook_2dclient_2derror_2dquark.Code1",
    "org.gtk.GDBus.UnmappedGError.Quark._e_2dbook_2dbackend_2dsqlite_2derror_2dquark.Code2",
];
/// "No such book" and "no such source" from the address book.
const BOOK_NOT_FOUND: [&str; 3] = [
    "org.gtk.GDBus.UnmappedGError.Quark._e_2dbook_2dclient_2derror_2dquark.Code0",
    "org.gtk.GDBus.UnmappedGError.Quark._e_2dbook_2dclient_2derror_2dquark.Code3",
    "org.freedesktop.DBus.Error.FileNotFound",
];

type Properties = HashMap<String, OwnedValue>;
type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

/// Memory-only store of recent vCard import batches for one-shot undo. Never persisted or logged.
#[derive(Default)]
pub(super) struct ImportUndoStore {
    batches: Mutex<VecDeque<(String, UndoBatch)>>,
}

#[derive(Clone)]
struct UndoBatch {
    created_ids: Vec<String>,
    modified_prior_vcards: Vec<(String, String)>,
}

impl ImportUndoStore {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn record(&self, batch: UndoBatch) -> String {
        let batch_id = format!("imp-{}", uuid::Uuid::new_v4());
        let mut guard = self
            .batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.push_back((batch_id.clone(), batch));
        while guard.len() > MAX_UNDO_BATCHES {
            guard.pop_front();
        }
        batch_id
    }

    fn contains(&self, batch_id: &str) -> bool {
        let guard = self
            .batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.iter().any(|(id, _)| id == batch_id)
    }

    fn get(&self, batch_id: &str) -> Option<UndoBatch> {
        let guard = self
            .batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .iter()
            .find(|(id, _)| id == batch_id)
            .map(|(_, batch)| batch.clone())
    }

    fn update(&self, batch_id: &str, remaining: UndoBatch) {
        let mut guard = self
            .batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, existing)) = guard.iter_mut().find(|(id, _)| id == batch_id) {
            *existing = remaining;
        }
    }

    fn remove(&self, batch_id: &str) {
        let mut guard = self
            .batches
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(position) = guard.iter().position(|(id, _)| id == batch_id) {
            guard.remove(position);
        }
    }
}

/// EDS's registry of the accounts and stores it knows, each a source.
#[zbus::proxy(
    interface = "org.freedesktop.DBus.ObjectManager",
    default_service = "org.gnome.evolution.dataserver.Sources5",
    default_path = "/org/gnome/evolution/dataserver/SourceManager"
)]
trait Sources {
    fn get_managed_objects(&self) -> zbus::Result<ManagedObjects>;
}

#[zbus::proxy(
    interface = "org.gnome.evolution.dataserver.AddressBookFactory",
    default_service = "org.gnome.evolution.dataserver.AddressBook10",
    default_path = "/org/gnome/evolution/dataserver/AddressBookFactory"
)]
trait Factory {
    /// The object and the bus name the address book of this source is served at.
    fn open_address_book(&self, source_uid: &str) -> zbus::Result<(String, String)>;
}

#[zbus::proxy(interface = "org.gnome.evolution.dataserver.AddressBook")]
trait Book {
    /// Loads the address book; every other call is refused before it.
    fn open(&self) -> zbus::Result<Vec<String>>;
    fn close(&self) -> zbus::Result<()>;
    fn get_contact(&self, uid: &str) -> zbus::Result<String>;
    fn get_contact_list(&self, query: &str) -> zbus::Result<Vec<String>>;
    fn create_contacts(&self, vcards: &[&str], opflags: u32) -> zbus::Result<Vec<String>>;
    fn modify_contacts(&self, vcards: &[&str], opflags: u32) -> zbus::Result<()>;
    fn remove_contacts(&self, uids: &[&str], opflags: u32) -> zbus::Result<()>;
    /// A view of the contacts a query finds: an object that says when one of them changes.
    fn get_view(&self, query: &str) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(interface = "org.gnome.evolution.dataserver.AddressBookView")]
trait View {
    fn set_flags(&self, flags: u32) -> zbus::Result<()>;
    fn start(&self) -> zbus::Result<()>;
}

/// Says each change of the address book until the caller stops waiting: a contact added,
/// changed or removed by anyone, the phone's own apps included. EDS tells it through a view of
/// every contact, kept for as long as this runs; what the view says of a contact is counted and
/// never read. When EDS stops, the view is made again once EDS runs again, which the next
/// request to it brings about. Nothing of this runs while nobody follows.
pub(super) async fn follow(bus: &Connection, tell: &Tell) {
    // Asked for before the first view, so no start of EDS is missed while one is made.
    let Ok(mut starts) = owner_changes(bus, super::ADDRESS_BOOK.0).await else {
        return;
    };
    loop {
        if let Some(mut said) = Contacts::new(bus, None).view().await {
            // A contact changed while the view was being made reached nobody: said once.
            tell.changed();
            while let Some(Ok(message)) = said.next().await {
                let header = message.header();
                match header.member().map(|member| member.as_str()) {
                    Some(
                        "ObjectsAdded" | "ObjectsModified" | "ObjectsRemoved" | "ContentChanged",
                    ) => {
                        tell.changed();
                    }
                    // The address book left the bus.
                    Some("NameOwnerChanged") if !started(&message) => break,
                    _ => {}
                }
            }
            // Without its view, anything may change unseen.
            tell.changed();
        }
        loop {
            match starts.next().await {
                Some(Ok(message)) if started(&message) => break,
                Some(_) => {}
                None => return,
            }
        }
    }
}

/// The changes of who owns `name` on `bus`.
async fn owner_changes(bus: &Connection, name: &str) -> zbus::Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .arg(0, name)?
        .build();
    MessageStream::for_match_rule(rule, bus, None).await
}

/// Whether a change of owner gave the name an owner.
fn started(owner_change: &Message) -> bool {
    owner_change
        .body()
        .deserialize::<(&str, &str, &str)>()
        .is_ok_and(|(_, _, new_owner)| !new_owner.is_empty())
}

pub(super) struct Contacts<'a> {
    bus: &'a Connection,
    undo: Option<&'a ImportUndoStore>,
}

impl<'a> Contacts<'a> {
    pub(super) fn new(bus: &'a Connection, undo: Option<&'a ImportUndoStore>) -> Self {
        Self { bus, undo }
    }

    pub(super) async fn run(
        &self,
        command: ContactsCommand,
    ) -> Result<ContactsResult, DaemonError> {
        let step = Step::checked(command, self.undo).await?;
        let book = self.open().await?;
        let result = step.run(&book, self.undo).await;
        // EDS keeps an address book loaded for as long as a client holds it.
        if let Err(error) = book.close().await {
            log_debug(
                "the address book was not closed",
                serde_json::json!({"error": error_name(&error)}),
            );
        }
        result
    }

    /// A started view of every contact: its signals, and the address book's leaving the bus.
    async fn view(&self) -> Option<BoxStream<'static, zbus::Result<Message>>> {
        let book = self.open().await.ok()?;
        let made = async {
            let service = book.inner().destination().to_owned();
            let path = book.get_view(EVERY_CONTACT).await?;
            let signals = MatchRule::builder()
                .msg_type(Type::Signal)
                .sender(service.clone())?
                .interface(VIEW)?
                .path(path.as_str())?
                .build();
            let signals = MessageStream::for_match_rule(signals, self.bus, None).await?;
            let leaving = owner_changes(self.bus, service.as_str()).await?;
            let view = ViewProxy::builder(self.bus)
                .destination(service)?
                .path(path)?;
            let view = uncached(view).await?;
            view.set_flags(VIEW_FLAGS_NONE).await?;
            view.start().await?;
            zbus::Result::Ok(select(signals, leaving).boxed())
        };
        match made.await {
            Ok(said) => Some(said),
            Err(error) => {
                log_debug(
                    "the address book gave no view of its contacts",
                    serde_json::json!({"error": error_name(&error)}),
                );
                None
            }
        }
    }

    /// The phone's own address book, loaded.
    async fn open(&self) -> Result<BookProxy<'a>, DaemonError> {
        let sources = SourcesProxy::new(self.bus).await.map_err(refused)?;
        let sources = sources.get_managed_objects().await.map_err(refused)?;
        fn text<'s>(source: &'s Properties, name: &str) -> &'s str {
            source
                .get(name)
                .and_then(|value| value.downcast_ref::<&str>().ok())
                .unwrap_or_default()
        }
        // A source's `Data` is its key file; an address book has the group of that name.
        let local_book = sources
            .values()
            .filter_map(|interfaces| interfaces.get(SOURCE))
            .any(|source| {
                text(source, "UID") == LOCAL_BOOK
                    && text(source, "Data")
                        .lines()
                        .any(|line| line.trim() == "[Address Book]")
            });
        if !local_book {
            return Err(no_local_book());
        }
        let factory = FactoryProxy::new(self.bus).await.map_err(refused)?;
        let (path, service) = factory
            .open_address_book(LOCAL_BOOK)
            .await
            .map_err(opening)?;
        let book = BookProxy::builder(self.bus)
            .destination(service)
            .map_err(refused)?
            .path(path)
            .map_err(refused)?;
        let book = uncached(book).await.map_err(refused)?;
        book.open().await.map_err(opening)?;
        Ok(book)
    }
}

enum ImportSource {
    Inline(String),
    File(PathBuf),
}

impl ImportSource {
    fn checked(vcard_text: Option<String>, path: Option<String>) -> Result<Self, DaemonError> {
        match (vcard_text, path) {
            (Some(text), None) => {
                if text.len() as u64 > MAX_IMPORT_BYTES {
                    return Err(failure(
                        "contacts_invalid",
                        "That vCard payload is larger than 16 MiB. Split it into smaller batches and try again.",
                    ));
                }
                Ok(Self::Inline(text))
            }
            (None, Some(path)) => {
                let trimmed = path.trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                    return Err(failure(
                        "contacts_invalid",
                        "Send a valid path to a .vcf file.",
                    ));
                }
                Ok(Self::File(PathBuf::from(trimmed)))
            }
            (None, None) => Err(failure(
                "contacts_invalid",
                "Send either vcard_text or path to import contacts.",
            )),
            (Some(_), Some(_)) => Err(failure(
                "contacts_invalid",
                "Send either vcard_text or path, not both.",
            )),
        }
    }

    async fn load(self) -> Result<String, DaemonError> {
        match self {
            Self::Inline(text) => Ok(text),
            Self::File(path) => {
                let metadata = tokio::fs::metadata(&path).await.map_err(|error| {
                    if error.kind() == std::io::ErrorKind::NotFound {
                        failure(
                            "contacts_invalid",
                            "That vCard file does not exist. Check the path and try again.",
                        )
                    } else {
                        failure(
                            "contacts_unavailable",
                            "The kernel could not read that vCard file. Check its permissions and try again.",
                        )
                    }
                })?;
                if !metadata.is_file() {
                    return Err(failure(
                        "contacts_invalid",
                        "That path is not a regular file. Send the path to a .vcf file.",
                    ));
                }
                if metadata.len() > MAX_IMPORT_BYTES {
                    return Err(failure(
                        "contacts_invalid",
                        "That vCard file is larger than 16 MiB. Split it into smaller files and try again.",
                    ));
                }
                let file = tokio::fs::File::open(&path).await.map_err(|error| {
                    if error.kind() == std::io::ErrorKind::NotFound {
                        failure(
                            "contacts_invalid",
                            "That vCard file does not exist. Check the path and try again.",
                        )
                    } else {
                        failure(
                            "contacts_unavailable",
                            "The kernel could not read that vCard file. Check its permissions and try again.",
                        )
                    }
                })?;
                let mut bytes = Vec::with_capacity(
                    usize::try_from(metadata.len())
                        .unwrap_or(0)
                        .min(1024 * 1024),
                );
                file.take(MAX_IMPORT_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .await
                    .map_err(|_| {
                        failure(
                            "contacts_unavailable",
                            "The kernel could not read that vCard file. Try again.",
                        )
                    })?;
                if bytes.len() as u64 > MAX_IMPORT_BYTES {
                    return Err(failure(
                        "contacts_invalid",
                        "That vCard file is larger than 16 MiB. Split it into smaller files and try again.",
                    ));
                }
                // Decode UTF-8, falling back to Latin-1 for legacy vCard 2.1 files.
                Ok(String::from_utf8(bytes).unwrap_or_else(|error| {
                    error.into_bytes().into_iter().map(char::from).collect()
                }))
            }
        }
    }
}

/// A contacts command whose input was checked, before the address book is asked anything.
enum Step {
    List {
        query: Option<Query>,
        limit: usize,
        offset: u32,
    },
    Get {
        id: String,
    },
    Create {
        fields: Fields,
    },
    Update {
        id: String,
        fields: Fields,
    },
    Delete {
        id: String,
    },
    PreviewImport {
        vcard_text: String,
    },
    ImportVcard {
        vcard_text: String,
    },
    UndoImport {
        batch_id: String,
    },
    ExportVcard {
        ids: Option<Vec<String>>,
    },
}

impl Step {
    async fn checked(
        command: ContactsCommand,
        undo: Option<&ImportUndoStore>,
    ) -> Result<Self, DaemonError> {
        Ok(match command {
            ContactsCommand::List {
                query,
                limit,
                offset,
            } => {
                let limit = limit.unwrap_or(CONTACTS_LIST_LIMIT);
                if !(1..=CONTACTS_LIST_LIMIT_MAX).contains(&limit) {
                    return Err(failure(
                        "contacts_limit_invalid",
                        "A list holds 1 to 2000 contacts. Send a limit in that range, and a query to narrow the list.",
                    ));
                }
                Self::List {
                    query: query.as_deref().and_then(Query::new),
                    limit: usize::from(limit),
                    offset: offset.unwrap_or(0),
                }
            }
            ContactsCommand::Get { id } => Self::Get { id: known(id)? },
            ContactsCommand::Create {
                name,
                phones,
                emails,
                note,
                organization,
                favorite,
                is_me,
            } => Self::Create {
                fields: fields(name, phones, emails, note, organization, favorite, is_me)?,
            },
            ContactsCommand::Update {
                id,
                name,
                phones,
                emails,
                note,
                organization,
                favorite,
                is_me,
            } => Self::Update {
                fields: fields(name, phones, emails, note, organization, favorite, is_me)?,
                id: known(id)?,
            },
            ContactsCommand::Delete { id } => Self::Delete { id: known(id)? },
            ContactsCommand::PreviewImport { vcard_text, path } => {
                let text = ImportSource::checked(vcard_text, path)?.load().await?;
                Self::PreviewImport { vcard_text: text }
            }
            ContactsCommand::ImportVcard { vcard_text, path } => {
                let text = ImportSource::checked(vcard_text, path)?.load().await?;
                Self::ImportVcard { vcard_text: text }
            }
            ContactsCommand::UndoImport { batch_id } => {
                let batch_id = known(batch_id)?;
                if !undo.is_some_and(|store| store.contains(&batch_id)) {
                    return Err(batch_not_found());
                }
                Self::UndoImport { batch_id }
            }
            ContactsCommand::ExportVcard { ids } => {
                let ids = match ids {
                    None => None,
                    Some(list) if list.is_empty() => None,
                    Some(list) => Some(list.into_iter().map(known).collect::<Result<Vec<_>, _>>()?),
                };
                Self::ExportVcard { ids }
            }
        })
    }

    async fn run(
        self,
        book: &BookProxy<'_>,
        undo: Option<&ImportUndoStore>,
    ) -> Result<ContactsResult, DaemonError> {
        match self {
            Self::List {
                query,
                limit,
                offset,
            } => {
                let cards = book
                    .get_contact_list(EVERY_CONTACT)
                    .await
                    .map_err(refused)?;
                let mut contacts: Vec<ContactSummary> = cards
                    .iter()
                    .filter_map(|card| summary(&Card::parse(card)))
                    .filter(|contact| query.as_ref().is_none_or(|query| query.finds(contact)))
                    .collect();
                // A contact without a name comes after the named ones.
                contacts.sort_by_cached_key(|contact| {
                    (
                        contact.name.is_empty(),
                        contact.name.to_lowercase(),
                        contact.id.clone(),
                    )
                });
                let total_len = contacts.len();
                let total = u32::try_from(total_len).unwrap_or(u32::MAX);
                let start = usize::try_from(offset).unwrap_or(usize::MAX).min(total_len);
                let page: Vec<ContactSummary> =
                    contacts.into_iter().skip(start).take(limit).collect();
                let end = start.saturating_add(page.len());
                let next_offset = (end < total_len).then(|| u32::try_from(end).unwrap_or(u32::MAX));
                Ok(ContactsResult::List {
                    contacts: page,
                    total,
                    next_offset,
                })
            }
            Self::Get { id } => {
                let card = book.get_contact(&id).await.map_err(refused)?;
                Ok(saved(id, &Card::parse(&card)))
            }
            Self::Create { fields } => {
                let card = Card::new(&fields);
                let ids = book
                    .create_contacts(&[card.to_text().as_str()], NO_FLAGS)
                    .await
                    .map_err(refused)?;
                let Some(id) = ids.into_iter().next() else {
                    log_warn(
                        "the address book did not name the contact it added",
                        serde_json::json!({}),
                    );
                    return Err(failure(
                        "contacts_unavailable",
                        "evolution-data-server did not name the contact it added. Read the list to see whether it is there before adding it again.",
                    ));
                };
                if fields.is_me {
                    clear_other_my_cards(book, &id).await?;
                }
                Ok(saved(id, &card))
            }
            Self::Update { id, fields } => {
                let card = book.get_contact(&id).await.map_err(refused)?;
                let mut card = Card::parse(&card);
                card.set(&fields);
                book.modify_contacts(&[card.to_text().as_str()], NO_FLAGS)
                    .await
                    .map_err(refused)?;
                if fields.is_me {
                    clear_other_my_cards(book, &id).await?;
                }
                Ok(saved(id, &card))
            }
            Self::Delete { id } => {
                book.remove_contacts(&[id.as_str()], NO_FLAGS)
                    .await
                    .map_err(refused)?;
                Ok(ContactsResult::Deleted { id })
            }
            Self::PreviewImport { vcard_text } => {
                let existing = book
                    .get_contact_list(EVERY_CONTACT)
                    .await
                    .map_err(refused)?;
                let plan = plan_import(&existing, &vcard_text);
                Ok(ContactsResult::ImportPreview {
                    total_in_file: plan.total_in_file,
                    new_count: plan.new_count,
                    merge_count: plan.merge_count,
                    unchanged_count: plan.unchanged_count,
                    skipped_count: plan.skipped_count,
                    items: plan.items,
                })
            }
            Self::ImportVcard { vcard_text } => {
                let existing = book
                    .get_contact_list(EVERY_CONTACT)
                    .await
                    .map_err(refused)?;
                let plan = plan_import(&existing, &vcard_text);
                let created_ids = if plan.pending_creates.is_empty() {
                    Vec::new()
                } else {
                    let texts: Vec<String> =
                        plan.pending_creates.iter().map(Card::to_text).collect();
                    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
                    book.create_contacts(&refs, NO_FLAGS)
                        .await
                        .map_err(refused)?
                };
                let mut modified_prior_vcards = Vec::new();
                let mut modified_texts = Vec::new();
                for slot in plan.existing {
                    if slot.changed {
                        modified_prior_vcards.push((slot.id, slot.original_raw));
                        modified_texts.push(slot.card.to_text());
                    }
                }
                if !modified_texts.is_empty() {
                    let refs: Vec<&str> = modified_texts.iter().map(String::as_str).collect();
                    book.modify_contacts(&refs, NO_FLAGS)
                        .await
                        .map_err(refused)?;
                }
                let batch = UndoBatch {
                    created_ids,
                    modified_prior_vcards,
                };
                let batch_id = match undo {
                    Some(store) => store.record(batch),
                    None => format!("imp-{}", uuid::Uuid::new_v4()),
                };
                Ok(ContactsResult::Imported {
                    batch_id,
                    total_in_file: plan.total_in_file,
                    created: plan.new_count,
                    merged: plan.merge_count,
                    unchanged: plan.unchanged_count,
                    skipped: plan.skipped_count,
                })
            }
            Self::UndoImport { batch_id } => {
                let Some(store) = undo else {
                    return Err(batch_not_found());
                };
                let Some(batch) = store.get(&batch_id) else {
                    return Err(batch_not_found());
                };
                let mut removed: u32 = 0;
                for (index, id) in batch.created_ids.iter().enumerate() {
                    match book.remove_contacts(&[id.as_str()], NO_FLAGS).await {
                        Ok(()) => removed = removed.saturating_add(1),
                        Err(error) if is_contact_not_found(&error) => {}
                        Err(error) => {
                            store.update(
                                &batch_id,
                                UndoBatch {
                                    created_ids: batch.created_ids[index..].to_vec(),
                                    modified_prior_vcards: batch.modified_prior_vcards,
                                },
                            );
                            return Err(refused(error));
                        }
                    }
                }
                let mut restored: u32 = 0;
                for (index, (_, prior_vcard)) in batch.modified_prior_vcards.iter().enumerate() {
                    match book
                        .modify_contacts(&[prior_vcard.as_str()], NO_FLAGS)
                        .await
                    {
                        Ok(()) => restored = restored.saturating_add(1),
                        Err(error) if is_contact_not_found(&error) => {}
                        Err(error) => {
                            store.update(
                                &batch_id,
                                UndoBatch {
                                    created_ids: Vec::new(),
                                    modified_prior_vcards: batch.modified_prior_vcards[index..]
                                        .to_vec(),
                                },
                            );
                            return Err(refused(error));
                        }
                    }
                }
                store.remove(&batch_id);
                Ok(ContactsResult::ImportUndone {
                    batch_id,
                    removed,
                    restored,
                })
            }
            Self::ExportVcard { ids } => {
                let cards = match ids {
                    None => book
                        .get_contact_list(EVERY_CONTACT)
                        .await
                        .map_err(refused)?,
                    Some(ids) => {
                        let mut found = Vec::with_capacity(ids.len());
                        for id in ids {
                            found.push(book.get_contact(&id).await.map_err(refused)?);
                        }
                        found
                    }
                };
                let count = u32::try_from(cards.len()).unwrap_or(u32::MAX);
                let vcard_text = cards
                    .iter()
                    .map(|raw| raw.trim_end_matches(['\r', '\n']))
                    .collect::<Vec<_>>()
                    .join("\r\n");
                Ok(ContactsResult::Exported { vcard_text, count })
            }
        }
    }
}

/// Clears `X-CHARIOX-MY-CARD` on every contact other than `keep_id` so at most one My Card exists.
async fn clear_other_my_cards(book: &BookProxy<'_>, keep_id: &str) -> Result<(), DaemonError> {
    let cards = book
        .get_contact_list(EVERY_CONTACT)
        .await
        .map_err(refused)?;
    let mut updated = Vec::new();
    for raw in &cards {
        let mut card = Card::parse(raw);
        if card.id().as_deref() != Some(keep_id) && card.clear_is_me() {
            updated.push(card.to_text());
        }
    }
    if !updated.is_empty() {
        let refs: Vec<&str> = updated.iter().map(String::as_str).collect();
        book.modify_contacts(&refs, NO_FLAGS)
            .await
            .map_err(refused)?;
    }
    Ok(())
}

struct ExistingSlot {
    id: String,
    original_raw: String,
    card: Card,
    changed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MyCardOwner {
    Existing(usize),
    Pending(usize),
}

struct ImportPlan {
    total_in_file: u32,
    new_count: u32,
    merge_count: u32,
    unchanged_count: u32,
    skipped_count: u32,
    items: Vec<ContactImportPreviewItem>,
    existing: Vec<ExistingSlot>,
    pending_creates: Vec<Card>,
}

fn plan_import(existing_vcards: &[String], vcard_text: &str) -> ImportPlan {
    let mut existing: Vec<ExistingSlot> = existing_vcards
        .iter()
        .filter_map(|raw| {
            let card = Card::parse(raw);
            let id = card.id()?;
            Some(ExistingSlot {
                id,
                original_raw: raw.clone(),
                card,
                changed: false,
            })
        })
        .collect();
    let mut pending_creates: Vec<Card> = Vec::new();
    let mut items: Vec<ContactImportPreviewItem> = Vec::new();
    let mut total_in_file: u32 = 0;
    let mut new_count: u32 = 0;
    let mut merge_count: u32 = 0;
    let mut unchanged_count: u32 = 0;
    let mut skipped_count: u32 = 0;
    let mut my_card_owner: Option<MyCardOwner> = None;

    for raw_card in vcard::split_vcards(vcard_text) {
        total_in_file = total_in_file.saturating_add(1);
        let incoming_card = Card::parse(&raw_card);
        let incoming_fields = sanitize_imported_fields(incoming_card.fields());
        if incoming_fields.name.is_empty()
            && incoming_fields.phones.is_empty()
            && incoming_fields.emails.is_empty()
        {
            skipped_count = skipped_count.saturating_add(1);
            continue;
        }
        let incoming_photo = incoming_card.normalized_photo_line();
        let has_photo = incoming_photo.is_some();

        if let Some(index) = existing
            .iter()
            .position(|slot| cards_match(&slot.card, &incoming_fields))
        {
            let existing_id = Some(existing[index].id.clone());
            let prior_name = existing[index].card.name();
            let existing_name = (!prior_name.is_empty()).then_some(prior_name);
            let did_change =
                merge_into_card(&mut existing[index].card, &incoming_fields, incoming_photo);
            let action = if did_change {
                existing[index].changed = true;
                if incoming_fields.is_me {
                    my_card_owner = Some(MyCardOwner::Existing(index));
                }
                merge_count = merge_count.saturating_add(1);
                ContactImportAction::Merge
            } else {
                unchanged_count = unchanged_count.saturating_add(1);
                ContactImportAction::Unchanged
            };
            items.push(ContactImportPreviewItem {
                action,
                name: incoming_fields.name,
                existing_id,
                existing_name,
                phones: incoming_fields.phones,
                emails: incoming_fields.emails,
                has_photo,
            });
            continue;
        }

        if let Some(index) = pending_creates
            .iter()
            .position(|card| cards_match(card, &incoming_fields))
        {
            let prior_name = pending_creates[index].name();
            let existing_name = (!prior_name.is_empty()).then_some(prior_name);
            let did_change = merge_into_card(
                &mut pending_creates[index],
                &incoming_fields,
                incoming_photo,
            );
            let action = if did_change {
                if incoming_fields.is_me {
                    my_card_owner = Some(MyCardOwner::Pending(index));
                }
                merge_count = merge_count.saturating_add(1);
                ContactImportAction::Merge
            } else {
                unchanged_count = unchanged_count.saturating_add(1);
                ContactImportAction::Unchanged
            };
            items.push(ContactImportPreviewItem {
                action,
                name: incoming_fields.name,
                existing_id: None,
                existing_name,
                phones: incoming_fields.phones,
                emails: incoming_fields.emails,
                has_photo,
            });
            continue;
        }

        let new_card = incoming_card.to_imported_vcard3(&incoming_fields);
        let index = pending_creates.len();
        if incoming_fields.is_me {
            my_card_owner = Some(MyCardOwner::Pending(index));
        }
        pending_creates.push(new_card);
        new_count = new_count.saturating_add(1);
        items.push(ContactImportPreviewItem {
            action: ContactImportAction::Create,
            name: incoming_fields.name,
            existing_id: None,
            existing_name: None,
            phones: incoming_fields.phones,
            emails: incoming_fields.emails,
            has_photo,
        });
    }

    if let Some(owner) = my_card_owner {
        for (index, slot) in existing.iter_mut().enumerate() {
            if owner != MyCardOwner::Existing(index) && slot.card.clear_is_me() {
                slot.changed = true;
            }
        }
        for (index, card) in pending_creates.iter_mut().enumerate() {
            if owner != MyCardOwner::Pending(index) {
                card.clear_is_me();
            }
        }
    }

    ImportPlan {
        total_in_file,
        new_count,
        merge_count,
        unchanged_count,
        skipped_count,
        items,
        existing,
        pending_creates,
    }
}

fn sanitize_single_line(text: &str) -> String {
    text.chars()
        .filter_map(|character| match character {
            '\r' | '\n' | '\t' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn sanitize_note(text: &str) -> String {
    text.replace("\r\n", "\n")
        .chars()
        .filter(|character| !character.is_control() || matches!(character, '\n' | '\t'))
        .collect::<String>()
        .trim()
        .to_owned()
}

fn sanitize_imported_fields(fields: Fields) -> Fields {
    let phones = fields
        .phones
        .into_iter()
        .filter_map(|phone| {
            let number = sanitize_single_line(&phone.number);
            (!number.is_empty()).then_some(ContactPhone {
                number,
                label: phone.label,
            })
        })
        .collect();
    let emails = fields
        .emails
        .into_iter()
        .filter_map(|email| {
            let address = sanitize_single_line(&email.address);
            (!address.is_empty()).then_some(ContactEmail {
                address,
                label: email.label,
            })
        })
        .collect();
    let note = fields
        .note
        .map(|text| sanitize_note(&text))
        .filter(|text| !text.is_empty());
    let organization = fields
        .organization
        .map(|text| sanitize_single_line(&text))
        .filter(|text| !text.is_empty());
    Fields {
        name: sanitize_single_line(&fields.name),
        phones,
        emails,
        note,
        organization,
        favorite: fields.favorite,
        is_me: fields.is_me,
    }
}

fn cards_match(existing: &Card, incoming: &Fields) -> bool {
    let existing_phones = existing.phones();
    if incoming.phones.iter().any(|inc| {
        existing_phones
            .iter()
            .any(|ex| phone_matches(&ex.number, &inc.number))
    }) {
        return true;
    }
    let existing_emails = existing.emails();
    if incoming.emails.iter().any(|inc| {
        existing_emails
            .iter()
            .any(|ex| ex.address.trim().eq_ignore_ascii_case(inc.address.trim()))
    }) {
        return true;
    }
    // Name-only cards (no phones and no emails on either side) match by exact case-insensitive
    // name so re-importing an exported address book stays idempotent without ever colliding two
    // different people who carry phone numbers or emails.
    if existing_phones.is_empty()
        && existing_emails.is_empty()
        && incoming.phones.is_empty()
        && incoming.emails.is_empty()
        && !incoming.name.is_empty()
    {
        return existing.name().trim().to_lowercase() == incoming.name.trim().to_lowercase();
    }
    false
}

fn phone_matches(one: &str, other: &str) -> bool {
    same_number(one, other)
        || (digits(one).is_empty()
            && digits(other).is_empty()
            && one.trim().eq_ignore_ascii_case(other.trim()))
}

fn merge_into_card(target: &mut Card, incoming: &Fields, incoming_photo: Option<Line>) -> bool {
    let mut merged = target.fields();
    let mut changed = false;

    if merged.name.is_empty() && !incoming.name.is_empty() {
        merged.name = incoming.name.clone();
        changed = true;
    }
    if merged.organization.is_none() && incoming.organization.is_some() {
        merged.organization = incoming.organization.clone();
        changed = true;
    }
    if merged.note.is_none() && incoming.note.is_some() {
        merged.note = incoming.note.clone();
        changed = true;
    }
    for phone in &incoming.phones {
        if !merged
            .phones
            .iter()
            .any(|existing| phone_matches(&existing.number, &phone.number))
        {
            merged.phones.push(phone.clone());
            changed = true;
        }
    }
    for email in &incoming.emails {
        if !merged.emails.iter().any(|existing| {
            existing
                .address
                .trim()
                .eq_ignore_ascii_case(email.address.trim())
        }) {
            merged.emails.push(email.clone());
            changed = true;
        }
    }
    if !merged.favorite && incoming.favorite {
        merged.favorite = true;
        changed = true;
    }
    if !merged.is_me && incoming.is_me {
        merged.is_me = true;
        changed = true;
    }
    if changed {
        target.set(&merged);
    }
    if !target.has_photo_line() {
        if let Some(photo_line) = incoming_photo {
            target.set_photo_line(photo_line);
            changed = true;
        }
    }
    changed
}

/// An id the address book can have given. One with a control character it never gave, and the
/// bus would drop the kernel's connection over it.
fn known(id: String) -> Result<String, DaemonError> {
    if id.is_empty() || id.chars().any(char::is_control) {
        return Err(not_found());
    }
    Ok(id)
}

/// The fields of a contact to save, trimmed and checked: a contact nobody could find again, or
/// an entry without its value, is refused before the address book is asked.
fn fields(
    name: String,
    phones: Vec<ContactPhone>,
    emails: Vec<ContactEmail>,
    note: Option<String>,
    organization: Option<String>,
    favorite: bool,
    is_me: bool,
) -> Result<Fields, DaemonError> {
    let filled = |text: Option<String>| {
        text.map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
    };
    let fields = Fields {
        name: name.trim().to_owned(),
        phones: phones
            .into_iter()
            .map(|phone| ContactPhone {
                number: phone.number.trim().to_owned(),
                label: phone.label,
            })
            .collect(),
        emails: emails
            .into_iter()
            .map(|email| ContactEmail {
                address: email.address.trim().to_owned(),
                label: email.label,
            })
            .collect(),
        note: filled(note),
        organization: filled(organization),
        favorite,
        is_me,
    };
    if fields.name.is_empty() && fields.phones.is_empty() && fields.emails.is_empty() {
        return Err(failure(
            "contacts_invalid",
            "A contact needs a name, a phone number or an email address. Send at least one of them.",
        ));
    }
    if fields.phones.iter().any(|phone| phone.number.is_empty())
        || fields.emails.iter().any(|email| email.address.is_empty())
    {
        return Err(failure(
            "contacts_invalid",
            "A phone entry needs its number and an email entry its address. Fill each one in or leave the entry out.",
        ));
    }
    // A line break is fine in a note; other control characters are in no name or number.
    let plain = |text: &str| {
        text.chars()
            .all(|character| !character.is_control() || matches!(character, '\n' | '\r' | '\t'))
    };
    let all_plain = [
        Some(&fields.name),
        fields.note.as_ref(),
        fields.organization.as_ref(),
    ]
    .into_iter()
    .flatten()
    .chain(fields.phones.iter().map(|phone| &phone.number))
    .chain(fields.emails.iter().map(|email| &email.address))
    .all(|text| plain(text));
    if !all_plain {
        return Err(failure(
            "contacts_invalid",
            "A contact's text cannot hold control characters. Send it as plain text.",
        ));
    }
    Ok(fields)
}

/// A card as a list shows it. A card without an id cannot be named in a later command, so it
/// is left out; EDS gives every contact it stores one.
fn summary(card: &Card) -> Option<ContactSummary> {
    Some(ContactSummary {
        id: card.id()?,
        name: card.name(),
        phones: card.phones(),
        emails: card.emails(),
        organization: card.organization(),
        favorite: card.favorite(),
        is_me: card.is_me(),
        photo_data_url: card.photo_data_url(),
    })
}

/// The contact a card holds, under the id the address book knows it by.
fn saved(id: String, card: &Card) -> ContactsResult {
    ContactsResult::Contact {
        contact: Contact {
            id,
            name: card.name(),
            phones: card.phones(),
            emails: card.emails(),
            note: card.note(),
            organization: card.organization(),
            favorite: card.favorite(),
            is_me: card.is_me(),
            photo_data_url: card.photo_data_url(),
        },
    }
}

/// What a list is narrowed by.
struct Query {
    /// The text in lower case, looked for in names, organizations and email addresses.
    text: String,
    /// The query as a phone number, when it reads as one: digits and the signs numbers are
    /// written with.
    number: Option<String>,
}

impl Query {
    /// `None` for a blank query, which narrows nothing.
    fn new(query: &str) -> Option<Self> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        let number = query
            .chars()
            .all(|character| character.is_ascii_digit() || " -()./+".contains(character))
            && query.chars().any(|character| character.is_ascii_digit());
        Some(Self {
            text: query.to_lowercase(),
            number: number.then(|| query.to_owned()),
        })
    }

    fn finds(&self, contact: &ContactSummary) -> bool {
        contact.name.to_lowercase().contains(&self.text)
            || contact
                .organization
                .as_deref()
                .is_some_and(|org| org.to_lowercase().contains(&self.text))
            || contact
                .emails
                .iter()
                .any(|email| email.address.to_lowercase().contains(&self.text))
            || self.number.as_deref().is_some_and(|number| {
                contact.phones.iter().any(|phone| {
                    same_number(number, &phone.number)
                        || digits(&phone.number).contains(&digits(number))
                })
            })
    }
}

fn digits(number: &str) -> String {
    number
        .chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
}

/// A phone number as it is dialled: its digits, and whether they start with a country code.
struct Dialled {
    international: bool,
    digits: String,
}

impl Dialled {
    fn of(number: &str) -> Option<Self> {
        let all = digits(number);
        let plus = number
            .chars()
            .find(|character| character.is_ascii_digit() || *character == '+')
            == Some('+');
        let (international, digits) = if plus {
            (true, all)
        } else if let Some(rest) = all.strip_prefix("00") {
            // `00` is how most networks dial what is written `+`.
            (true, rest.to_owned())
        } else {
            (false, all)
        };
        (!digits.is_empty()).then_some(Self {
            international,
            digits,
        })
    }

    /// The digits without the `0` many countries dial before a number inside the country.
    fn without_trunk_zero(&self) -> &str {
        self.digits.strip_prefix('0').unwrap_or(&self.digits)
    }

    /// Whether this number with a country code is `national` seen from abroad: the country
    /// code, which is one to three digits, then the national number with or without its `0`.
    fn is_abroad_form_of(&self, national: &Self) -> bool {
        [national.digits.as_str(), national.without_trunk_zero()]
            .into_iter()
            .any(|national| {
                self.digits
                    .strip_suffix(national)
                    .is_some_and(|country| (1..=3).contains(&country.len()))
            })
    }
}

/// Whether two numbers written differently reach the same phone: spaces, dashes, brackets and
/// dots do not count, and a number written without its country code is the same as the one
/// written with it, as a caller's number arrives in one form and is saved in the other.
pub(super) fn same_number(one: &str, other: &str) -> bool {
    let (Some(one), Some(other)) = (Dialled::of(one), Dialled::of(other)) else {
        return false;
    };
    match (one.international, other.international) {
        (true, true) => one.digits == other.digits,
        (false, false) => one.without_trunk_zero() == other.without_trunk_zero(),
        (true, false) => one.is_abroad_form_of(&other),
        (false, true) => other.is_abroad_form_of(&one),
    }
}

fn failure(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

fn not_found() -> DaemonError {
    failure(
        "contacts_not_found",
        "The address book has no contact with that id. Read the list again and use an id it shows.",
    )
}

fn batch_not_found() -> DaemonError {
    failure(
        "contacts_not_found",
        "No recent import matches that batch id, or it was already undone.",
    )
}

fn is_contact_not_found(error: &zbus::Error) -> bool {
    refusal_name(error)
        .as_deref()
        .is_some_and(|name| CONTACT_NOT_FOUND.contains(&name))
}

fn no_local_book() -> DaemonError {
    failure(
        "contacts_absent",
        "evolution-data-server keeps no address book on this machine for the kernel's user. Open the phone's contacts app once so that it is set up, then try again.",
    )
}

/// A refusal while the address book is found and loaded: one it does not have is absent.
fn opening(error: zbus::Error) -> DaemonError {
    match refusal_name(&error).as_deref() {
        Some(name) if BOOK_NOT_FOUND.contains(&name) => no_local_book(),
        _ => refused(error),
    }
}

/// EDS's refusal in plain words.
fn refused(error: zbus::Error) -> DaemonError {
    if timed_out(&error) {
        return failure(
            "contacts_unavailable",
            "evolution-data-server did not answer in time. Try again.",
        );
    }
    match refusal_name(&error).as_deref() {
        // Neither running nor installed to be started.
        Some("org.freedesktop.DBus.Error.ServiceUnknown") => failure(
            "contacts_absent",
            "This machine has no address book: evolution-data-server is not installed for the kernel's user. That is normal for a server; contacts are kept on a phone or a desktop.",
        ),
        Some(name) if CONTACT_NOT_FOUND.contains(&name) => not_found(),
        Some(name)
            if !matches!(
                name,
                "org.freedesktop.DBus.Error.NameHasNoOwner" | "org.freedesktop.DBus.Error.NoReply"
            ) && !name.starts_with("org.freedesktop.DBus.Error.Spawn.") =>
        {
            log_warn(
                "evolution-data-server refused a contacts request",
                serde_json::json!({"error": name}),
            );
            failure(
                "contacts_refused",
                "evolution-data-server refused that; the kernel's log names its reason. Try again.",
            )
        }
        _ => {
            log_warn(
                "evolution-data-server does not answer a contacts request",
                serde_json::json!({"error": error_name(&error)}),
            );
            failure(
                "contacts_unavailable",
                "evolution-data-server does not answer. Try again in a moment.",
            )
        }
    }
}
