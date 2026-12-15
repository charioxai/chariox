//! The person's address book through evolution-data-server (EDS), the store the phone's own
//! apps keep contacts in: GNOME Contacts, Calls and Chatty read the same one, so a contact added
//! here shows up there, and the other way around. EDS lives on the session bus and starts when
//! it is first asked.
//!
//! Contact data is the person's. Nothing of it is logged: unlike the other device services,
//! which write what a service said, the log here tells the name of a refusal and never its
//! text, which could quote a contact.
use super::vcard::{Card, Fields};
use super::{error_name, log_debug, log_warn, refusal_name, timed_out, uncached, Tell};
use crate::error::DaemonError;
use crate::local::{
    Contact, ContactEmail, ContactPhone, ContactSummary, ContactsCommand, ContactsResult,
    CONTACTS_LIST_LIMIT, CONTACTS_LIST_LIMIT_MAX,
};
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
    let Ok(mut starts) = owner_changes(bus, super::ADDRESS_BOOK.0).await else {
        return;
    };
    loop {
        if let Some(mut said) = Contacts::new(bus).view().await {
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
}

impl<'a> Contacts<'a> {
    pub(super) fn new(bus: &'a Connection) -> Self {
        Self { bus }
    }

    pub(super) async fn run(
        &self,
        command: ContactsCommand,
    ) -> Result<ContactsResult, DaemonError> {
        let step = Step::checked(command)?;
        let book = self.open().await?;
        let result = step.run(&book).await;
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

/// A contacts command whose input was checked, before the address book is asked anything.
enum Step {
    List { query: Option<Query>, limit: usize },
    Get { id: String },
    Create { fields: Fields },
    Update { id: String, fields: Fields },
    Delete { id: String },
}

impl Step {
    fn checked(command: ContactsCommand) -> Result<Self, DaemonError> {
        Ok(match command {
            ContactsCommand::List { query, limit } => {
                let limit = limit.unwrap_or(CONTACTS_LIST_LIMIT);
                if !(1..=CONTACTS_LIST_LIMIT_MAX).contains(&limit) {
                    return Err(failure(
                        "contacts_limit_invalid",
                        "A list holds 1 to 200 contacts. Send a limit in that range, and a query to narrow the list.",
                    ));
                }
                Self::List {
                    query: query.as_deref().and_then(Query::new),
                    limit: usize::from(limit),
                }
            }
            ContactsCommand::Get { id } => Self::Get { id: known(id)? },
            ContactsCommand::Create {
                name,
                phones,
                emails,
                note,
                organization,
            } => Self::Create {
                fields: fields(name, phones, emails, note, organization)?,
            },
            ContactsCommand::Update {
                id,
                name,
                phones,
                emails,
                note,
                organization,
            } => Self::Update {
                fields: fields(name, phones, emails, note, organization)?,
                id: known(id)?,
            },
            ContactsCommand::Delete { id } => Self::Delete { id: known(id)? },
        })
    }

    async fn run(self, book: &BookProxy<'_>) -> Result<ContactsResult, DaemonError> {
        match self {
            Self::List { query, limit } => {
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
                let total = u32::try_from(contacts.len()).unwrap_or(u32::MAX);
                contacts.truncate(limit);
                Ok(ContactsResult::List { contacts, total })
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
                Ok(saved(id, &card))
            }
            Self::Update { id, fields } => {
                let card = book.get_contact(&id).await.map_err(refused)?;
                let mut card = Card::parse(&card);
                card.set(&fields);
                book.modify_contacts(&[card.to_text().as_str()], NO_FLAGS)
                    .await
                    .map_err(refused)?;
                Ok(saved(id, &card))
            }
            Self::Delete { id } => {
                book.remove_contacts(&[id.as_str()], NO_FLAGS)
                    .await
                    .map_err(refused)?;
                Ok(ContactsResult::Deleted { id })
            }
        }
    }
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
        },
    }
}

/// What a list is narrowed by.
struct Query {
    /// The text in lower case, looked for in names and email addresses.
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
