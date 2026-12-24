//! The phone's own address book, which evolution-data-server (EDS) keeps for GNOME Contacts, Calls and Chatty, as the
//! contact exchange uses it: all cards at once, one step at a time, and word of every change. EDS lives on the session
//! bus and starts when it is first asked.
//!
//! Contact data is the person's. Nothing of it is logged: unlike the other device services, which write what a
//! service said, the log here tells the name of a refusal and never its text, which could quote a contact.
use super::{error_name, log_debug, log_warn, refusal_name, timed_out, uncached, Tell};
use super::{Bus, DeviceServices};
use crate::durable_state::person_contacts::{BookCard, ContactChange};
use crate::error::DaemonError;
use crate::person_contacts::vcard::{is_same_card, Card};
use crate::person_contacts::{BookStep, CardNow};
use futures_util::stream::{select, BoxStream};
use futures_util::StreamExt as _;
use std::collections::HashMap;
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
    let Ok(mut starts) = owner_changes(bus, super::ADDRESS_BOOK).await else {
        return;
    };
    loop {
        if let Some(mut said) = AddressBook(bus).view().await {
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

/// The local address book on this bus.
struct AddressBook<'a>(&'a Connection);

impl<'a> AddressBook<'a> {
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
            let signals = MessageStream::for_match_rule(signals, self.0, None).await?;
            let leaving = owner_changes(self.0, service.as_str()).await?;
            let view = ViewProxy::builder(self.0)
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
        let sources = SourcesProxy::new(self.0).await.map_err(refused)?;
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
        let factory = FactoryProxy::new(self.0).await.map_err(refused)?;
        let (path, service) = factory
            .open_address_book(LOCAL_BOOK)
            .await
            .map_err(opening)?;
        let book = BookProxy::builder(self.0)
            .destination(service)
            .map_err(refused)?
            .path(path)
            .map_err(refused)?;
        let book = uncached(book).await.map_err(refused)?;
        book.open().await.map_err(opening)?;
        Ok(book)
    }
}

impl DeviceServices {
    /// Whether this machine has the program of a phone's address book, so one comes with the desktop session. A server
    /// has none.
    pub(crate) fn address_book_comes_with_a_session(&self) -> bool {
        self.environment
            .session_programs
            .iter()
            .filter_map(|folder| std::fs::read_dir(folder).ok())
            .flatten()
            .flatten()
            .any(|program| {
                program
                    .file_name()
                    .to_string_lossy()
                    .starts_with("org.gnome.evolution.dataserver.AddressBook")
            })
    }

    /// Every card as the address book holds it now.
    pub(crate) async fn address_book_cards(&self) -> Result<Vec<CardNow>, DaemonError> {
        let bus = self
            .request_bus(Bus::Session, self.environment.waits.call)
            .await?;
        let book = AddressBook(&bus).open().await?;
        let cards = book.get_contact_list(EVERY_CONTACT).await.map_err(refused);
        let _ = book.close().await;
        Ok(cards?
            .into_iter()
            .filter_map(|card| {
                let uid = Card::parse(&card).id()?;
                Some(CardNow { uid, card })
            })
            .collect())
    }

    /// Takes the steps in their order and hands on after each what is now agreed. A step whose card the phone's apps
    /// changed meanwhile is left out; the next exchange reads that change first. Answers how many were. Between that look and the write
    /// there is a moment in which a change by a phone's app would be written over: the address book has no way to
    /// refuse a write to a card that moved on.
    pub(crate) async fn address_book_steps(
        &self,
        steps: Vec<BookStep>,
        mut agreed: impl FnMut(ContactChange) -> Result<(), DaemonError> + Send,
    ) -> Result<usize, DaemonError> {
        if steps.is_empty() {
            return Ok(0);
        }
        let bus = self
            .request_bus(Bus::Session, self.environment.waits.call)
            .await?;
        let book = AddressBook(&bus).open().await?;
        let result = async {
            let mut left_out = 0;
            for step in steps {
                let is_still = |uid: String, before: String| {
                    let book = &book;
                    async move {
                        match book.get_contact(&uid).await {
                            Ok(card) => Ok(is_same_card(&card, &before)),
                            Err(error) if is_contact_not_found(&error) => Ok(false),
                            Err(error) => Err(refused(error)),
                        }
                    }
                };
                // Agreed is the card as written here and not as read afterwards, so a change made right after it is
                // seen as a change.
                match step {
                    BookStep::Add {
                        contact_id,
                        card,
                        photo,
                    } => {
                        let uids = book
                            .create_contacts(&[card.as_str()], NO_FLAGS)
                            .await
                            .map_err(refused)?;
                        // Without a uid the next exchange finds the card by the contact's id in it.
                        if let Some(uid) = uids.into_iter().next() {
                            agreed(ContactChange::AgreeOnCard(BookCard {
                                uid,
                                contact_id,
                                card,
                                photo,
                            }))?;
                        }
                    }
                    BookStep::Change {
                        uid,
                        contact_id,
                        before,
                        card,
                        photo,
                    } => {
                        if is_still(uid.clone(), before).await? {
                            book.modify_contacts(&[card.as_str()], NO_FLAGS)
                                .await
                                .map_err(refused)?;
                            agreed(ContactChange::AgreeOnCard(BookCard {
                                uid,
                                contact_id,
                                card,
                                photo,
                            }))?;
                        } else {
                            left_out += 1;
                        }
                    }
                    BookStep::Remove { uid, before } => {
                        if is_still(uid.clone(), before).await? {
                            book.remove_contacts(&[uid.as_str()], NO_FLAGS)
                                .await
                                .map_err(refused)?;
                            agreed(ContactChange::ForgetCard { uid })?;
                        } else {
                            left_out += 1;
                        }
                    }
                }
            }
            Ok(left_out)
        }
        .await;
        let _ = book.close().await;
        result
    }
}

fn failure(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

fn is_contact_not_found(error: &zbus::Error) -> bool {
    refusal_name(error)
        .as_deref()
        .is_some_and(|name| CONTACT_NOT_FOUND.contains(&name))
}

fn no_local_book() -> DaemonError {
    failure(
        "contacts_absent",
        "The phone's address book is not set up on this machine yet. Contacts work here without it.",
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
            "The phone's address book did not answer in time. Try again.",
        );
    }
    match refusal_name(&error).as_deref() {
        // Neither running nor installed to be started.
        Some("org.freedesktop.DBus.Error.ServiceUnknown") => failure(
            "contacts_absent",
            "This machine has no address book of a phone's. Contacts work here without one.",
        ),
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
                "The phone's address book refused that. Try again.",
            )
        }
        _ => {
            log_warn(
                "evolution-data-server does not answer a contacts request",
                serde_json::json!({"error": error_name(&error)}),
            );
            failure(
                "contacts_unavailable",
                "The phone's address book does not answer. Try again in a moment.",
            )
        }
    }
}
