//! Contacts against an evolution-data-server stand-in served on a private session bus with
//! EDS's own bus names, object paths, interfaces and method signatures (EDS 3.56, from its
//! `org.gnome.evolution.dataserver.AddressBook.xml` and `AddressBookFactory.xml`): the source
//! registry with its object manager, the address book factory, and the address book the factory
//! hands out under another bus name, as EDS serves each one from a process of its own.
use super::test_bus::PrivateBus;
use super::*;
use crate::local::{
    Contact, ContactEmail, ContactEmailLabel, ContactPhone, ContactPhoneLabel, ContactSummary,
    ContactsCommand, ContactsResult,
};
use crate::test_support::TestTempDir;
use std::sync::{Arc, Mutex, MutexGuard};

const BOOK_PATH: &str = "/org/gnome/evolution/dataserver/Subprocess/Backend/AddressBook/4242/2";
const BOOK_SERVICE: &str = "org.gnome.evolution.dataserver.Subprocess.Backend.AddressBookx4242x2";
const EVERY_CONTACT: &str = r#"(contains "x-evolution-any-field" "")"#;
const VIEW_PATH: &str =
    "/org/gnome/evolution/dataserver/Subprocess/Backend/AddressBook/4242/2/View/1";
const VIEW: &str = "org.gnome.evolution.dataserver.AddressBookView";

/// What the address book holds and what reached it.
#[derive(Default)]
struct World {
    /// Each stored card under its id, in the order it was added.
    cards: Vec<(String, String)>,
    added: u32,
    opened: bool,
    /// What reached the address book, in order: the method, and what it was called with when
    /// that is no contact.
    calls: Vec<String>,
    /// Listing never answers.
    hangs: bool,
    /// The address book takes no changes, as one that is read only.
    refuses_changes: bool,
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<World>>);

impl Shared {
    fn get(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

/// EDS's failures as they arrive on the bus. EDS gives its errors no D-Bus names, so GLib names
/// each by its kind and its number.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.gtk.GDBus.UnmappedGError.Quark")]
enum EdsError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// `E_BOOK_CLIENT_ERROR_CONTACT_NOT_FOUND`.
    #[zbus(name = "_e_2dbook_2dclient_2derror_2dquark.Code1")]
    ContactNotFound(String),
    /// `E_BOOK_SQLITE_ERROR_CONTACT_NOT_FOUND`, which a change to a contact that is gone passes on.
    #[zbus(name = "_e_2dbook_2dbackend_2dsqlite_2derror_2dquark.Code2")]
    NotInDatabase(String),
    /// `E_CLIENT_ERROR_PERMISSION_DENIED`.
    #[zbus(name = "_e_2dclient_2derror_2dquark.Code8")]
    PermissionDenied(String),
    /// `E_CLIENT_ERROR_INVALID_QUERY`.
    #[zbus(name = "_e_2dclient_2derror_2dquark.Code16")]
    InvalidQuery(String),
    /// `E_CLIENT_ERROR_OTHER_ERROR`.
    #[zbus(name = "_e_2dclient_2derror_2dquark.Code19")]
    Other(String),
    /// `E_CLIENT_ERROR_NOT_OPENED`.
    #[zbus(name = "_e_2dclient_2derror_2dquark.Code20")]
    NotOpened(String),
}

struct Source {
    uid: &'static str,
    data: &'static str,
}

#[zbus::interface(name = "org.gnome.evolution.dataserver.Source")]
impl Source {
    #[zbus(property, name = "UID")]
    fn uid(&self) -> String {
        self.uid.to_owned()
    }
    #[zbus(property)]
    fn data(&self) -> String {
        self.data.to_owned()
    }
}

struct Factory;

#[zbus::interface(name = "org.gnome.evolution.dataserver.AddressBookFactory")]
impl Factory {
    fn open_address_book(&self, source_uid: &str) -> zbus::fdo::Result<(String, String)> {
        if source_uid != "system-address-book" {
            // GLib's D-Bus name for the "not found" EDS answers an unknown source with.
            return Err(zbus::fdo::Error::FileNotFound(format!(
                "No such source for UID “{source_uid}”"
            )));
        }
        Ok((BOOK_PATH.to_owned(), BOOK_SERVICE.to_owned()))
    }
}

struct Book(Shared);

impl Book {
    /// Notes the call and refuses it before `Open`, as EDS does.
    fn called(&self, call: String) -> Result<MutexGuard<'_, World>, EdsError> {
        let mut world = self.0.get();
        world.calls.push(call);
        if !world.opened {
            return Err(EdsError::NotOpened("Not opened".to_owned()));
        }
        Ok(world)
    }

    fn changing(&self, call: String) -> Result<MutexGuard<'_, World>, EdsError> {
        let world = self.called(call)?;
        if world.refuses_changes {
            // EDS's own words can quote what it was asked to save.
            return Err(EdsError::PermissionDenied(
                "The address book cannot save Ana García".to_owned(),
            ));
        }
        Ok(world)
    }
}

/// The view of the address book's contacts that `GetView` names.
struct View(Shared);

#[zbus::interface(name = "org.gnome.evolution.dataserver.AddressBookView")]
impl View {
    fn set_flags(&self, flags: u32) {
        self.0.get().calls.push(format!("View.SetFlags {flags}"));
    }

    fn start(&self) {
        self.0.get().calls.push("View.Start".to_owned());
    }
}

fn uid_of(card: &str) -> Option<&str> {
    card.lines().find_map(|line| line.strip_prefix("UID:"))
}

#[zbus::interface(name = "org.gnome.evolution.dataserver.AddressBook")]
impl Book {
    fn open(&self) -> Vec<String> {
        let mut world = self.0.get();
        world.calls.push("Open".to_owned());
        world.opened = true;
        Vec::new()
    }

    fn close(&self) {
        let mut world = self.0.get();
        world.calls.push("Close".to_owned());
        world.opened = false;
    }

    fn get_view(&self, query: &str) -> Result<OwnedObjectPath, EdsError> {
        drop(self.called(format!("GetView {query}"))?);
        Ok(OwnedObjectPath::try_from(VIEW_PATH).unwrap())
    }

    fn get_contact(&self, uid: &str) -> Result<String, EdsError> {
        let world = self.called(format!("GetContact {uid}"))?;
        let card = world.cards.iter().find(|(id, _)| id == uid);
        card.map(|(_, card)| card.clone())
            .ok_or_else(|| EdsError::ContactNotFound(format!("Contact “{uid}” not found")))
    }

    async fn get_contact_list(&self, query: &str) -> Result<Vec<String>, EdsError> {
        let hangs = self.0.get().hangs;
        if hangs {
            std::future::pending::<()>().await;
        }
        let world = self.called(format!("GetContactList {query}"))?;
        if query != EVERY_CONTACT {
            return Err(EdsError::InvalidQuery(format!("Invalid query: {query}")));
        }
        Ok(world.cards.iter().map(|(_, card)| card.clone()).collect())
    }

    /// Gives each card an id and a revision, as the local address book does.
    fn create_contacts(&self, vcards: Vec<String>, opflags: u32) -> Result<Vec<String>, EdsError> {
        let mut world = self.changing(format!("CreateContacts {opflags}"))?;
        let mut ids = Vec::new();
        for card in vcards {
            world.added += 1;
            let id = format!("pas-id-{}", world.added);
            let frame = format!("UID:{id}\r\nREV:2026-12-10T18:00:00Z(1)\r\nEND:VCARD");
            world
                .cards
                .push((id.clone(), card.replace("END:VCARD", &frame)));
            ids.push(id);
        }
        Ok(ids)
    }

    fn modify_contacts(&self, vcards: Vec<String>, opflags: u32) -> Result<(), EdsError> {
        let mut world = self.changing(format!("ModifyContacts {opflags}"))?;
        for card in vcards {
            let Some(uid) = uid_of(&card).map(str::to_owned) else {
                return Err(EdsError::Other("No UID in the contact".to_owned()));
            };
            let Some(stored) = world.cards.iter_mut().find(|(id, _)| *id == uid) else {
                return Err(EdsError::NotInDatabase(format!(
                    "Contact “{uid}” not found"
                )));
            };
            stored.1 = card;
        }
        Ok(())
    }

    fn remove_contacts(&self, uids: Vec<String>, opflags: u32) -> Result<(), EdsError> {
        let mut world = self.changing(format!("RemoveContacts {} {opflags}", uids.join(" ")))?;
        for uid in uids {
            let Some(index) = world.cards.iter().position(|(id, _)| *id == uid) else {
                return Err(EdsError::ContactNotFound(format!(
                    "Contact “{uid}” not found"
                )));
            };
            world.cards.remove(index);
        }
        Ok(())
    }
}

/// What of evolution-data-server the machine has.
#[derive(Clone, Copy, PartialEq)]
enum Eds {
    /// As on the phone: the registry with its sources, among them the local address book.
    Phone,
    /// A registry that knows calendars only.
    NoAddressBook,
    /// Not installed.
    Missing,
}

struct Machine {
    _temp: TestTempDir,
    _bus: PrivateBus,
    _eds: Vec<zbus::Connection>,
    services: DeviceServices,
    world: Shared,
}

async fn machine_with(eds: Eds, shorten: fn(&mut DeviceWaits)) -> Machine {
    let temp = TestTempDir::new("device-contacts");
    let bus = PrivateBus::start(temp.path(), "session");
    let world = Shared::default();
    let mut served = Vec::new();
    if eds != Eds::Missing {
        let registry = bus.serve("org.gnome.evolution.dataserver.Sources5").await;
        let server = registry.object_server();
        let manager = "/org/gnome/evolution/dataserver/SourceManager";
        server.at(manager, zbus::fdo::ObjectManager).await.unwrap();
        let mut sources = vec![
            Source {
                uid: "local-stub",
                data: "[Data Source]\nDisplayName=On This Computer\nEnabled=true\nParent=\n",
            },
            Source {
                uid: "system-calendar",
                data: "[Data Source]\nDisplayName=Personal\nEnabled=true\nParent=local-stub\n\n[Calendar]\nBackendName=local\n",
            },
        ];
        if eds == Eds::Phone {
            sources.push(Source {
                uid: "system-address-book",
                data: "[Data Source]\nDisplayName=Personal\nEnabled=true\nParent=local-stub\n\n[Address Book]\nBackendName=local\n",
            });
        }
        for (number, source) in sources.into_iter().enumerate() {
            let path = format!("{manager}/Source_{}", number + 1);
            server.at(path, source).await.unwrap();
        }
        let factory = bus
            .serve("org.gnome.evolution.dataserver.AddressBook10")
            .await;
        factory
            .object_server()
            .at(
                "/org/gnome/evolution/dataserver/AddressBookFactory",
                Factory,
            )
            .await
            .unwrap();
        let book = bus.serve(BOOK_SERVICE).await;
        book.object_server()
            .at(BOOK_PATH, Book(world.clone()))
            .await
            .unwrap();
        book.object_server()
            .at(VIEW_PATH, View(world.clone()))
            .await
            .unwrap();
        served.extend([registry, factory, book]);
    }
    let mut environment = bus.environment(temp.path());
    shorten(&mut environment.waits);
    Machine {
        _temp: temp,
        _bus: bus,
        _eds: served,
        services: DeviceServices::new(environment),
        world,
    }
}

async fn phone() -> Machine {
    machine_with(Eds::Phone, |_| {}).await
}

/// A card as the address book stores it.
fn card(lines: &[&str]) -> String {
    format!("BEGIN:VCARD\r\n{}\r\nEND:VCARD", lines.join("\r\n"))
}

impl Machine {
    async fn contacts(&self, command: ContactsCommand) -> Result<ContactsResult, DaemonError> {
        match self
            .services
            .handle(DeviceCommand::Contacts(command))
            .await?
        {
            DeviceResult::Contacts { contacts } => Ok(contacts),
            other => panic!("expected a contacts result, got {other:?}"),
        }
    }

    async fn list(&self, query: Option<&str>, limit: Option<u16>) -> (Vec<ContactSummary>, u32) {
        let (contacts, total, _) = self.list_page(query, limit, None).await;
        (contacts, total)
    }

    async fn list_page(
        &self,
        query: Option<&str>,
        limit: Option<u16>,
        offset: Option<u32>,
    ) -> (Vec<ContactSummary>, u32, Option<u32>) {
        let query = query.map(str::to_owned);
        match self
            .contacts(ContactsCommand::List {
                query,
                limit,
                offset,
            })
            .await
        {
            Ok(ContactsResult::List {
                contacts,
                total,
                next_offset,
            }) => (contacts, total, next_offset),
            other => panic!("expected a list, got {other:?}"),
        }
    }

    /// The names a query finds, in the order of the list.
    async fn found(&self, query: &str) -> Vec<String> {
        let (contacts, _) = self.list(Some(query), None).await;
        contacts.into_iter().map(|contact| contact.name).collect()
    }

    async fn contact(&self, command: ContactsCommand) -> Contact {
        match self.contacts(command).await {
            Ok(ContactsResult::Contact { contact }) => contact,
            other => panic!("expected a contact, got {other:?}"),
        }
    }

    /// Stores cards as another app saved them; each names its own id.
    fn seed(&self, cards: &[String]) {
        let mut world = self.world.get();
        for card in cards {
            let id = uid_of(card).expect("a seeded card has its id").to_owned();
            world.cards.push((id, card.clone()));
        }
    }

    fn stored(&self, id: &str) -> String {
        let world = self.world.get();
        let card = world.cards.iter().find(|(stored, _)| stored == id);
        card.expect("the address book holds the card").1.clone()
    }

    fn calls(&self) -> Vec<String> {
        self.world.get().calls.clone()
    }
}

fn mobile(number: &str) -> ContactPhone {
    ContactPhone {
        number: number.to_owned(),
        label: Some(ContactPhoneLabel::Mobile),
    }
}

fn phone_number(number: &str, label: Option<ContactPhoneLabel>) -> ContactPhone {
    ContactPhone {
        number: number.to_owned(),
        label,
    }
}

fn email(address: &str, label: Option<ContactEmailLabel>) -> ContactEmail {
    ContactEmail {
        address: address.to_owned(),
        label,
    }
}

/// A contact with a name and one mobile number.
fn named(name: &str, number: &str) -> ContactsCommand {
    ContactsCommand::Create {
        name: name.to_owned(),
        phones: vec![mobile(number)],
        emails: Vec::new(),
        note: None,
        organization: None,
        favorite: false,
        is_me: false,
    }
}

fn code(error: DaemonError) -> (String, String) {
    match error {
        DaemonError::MachineRequest { code, message } => (code, message),
        other => panic!("expected a machine request refusal, got {other:?}"),
    }
}

fn refusal(code: &str, message: &str) -> (String, String) {
    (code.to_owned(), message.to_owned())
}

fn not_found() -> (String, String) {
    refusal(
        "contacts_not_found",
        "The address book has no contact with that id. Read the list again and use an id it shows.",
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_saves_a_card_the_phones_own_apps_read() {
    let phone = phone().await;

    let contact = phone
        .contact(ContactsCommand::Create {
            name: "  Ana García ".to_owned(),
            phones: vec![
                mobile("+34 612 345 678"),
                phone_number("956 000 111", Some(ContactPhoneLabel::Home)),
                phone_number("956 000 222", Some(ContactPhoneLabel::Work)),
                phone_number("956 000 333", Some(ContactPhoneLabel::Other)),
                phone_number("956 000 444", None),
            ],
            emails: vec![
                email("ana@example.org", Some(ContactEmailLabel::Home)),
                email("ana@harbour.example", Some(ContactEmailLabel::Work)),
                email("ana@club.example", Some(ContactEmailLabel::Other)),
                email("ana@else.example", None),
            ],
            note: Some("met at the harbour".to_owned()),
            organization: Some("Harbour Ltd".to_owned()),
            favorite: false,
            is_me: false,
        })
        .await;

    assert_eq!(
        contact,
        Contact {
            id: "pas-id-1".to_owned(),
            name: "Ana García".to_owned(),
            phones: vec![
                mobile("+34 612 345 678"),
                phone_number("956 000 111", Some(ContactPhoneLabel::Home)),
                phone_number("956 000 222", Some(ContactPhoneLabel::Work)),
                phone_number("956 000 333", Some(ContactPhoneLabel::Other)),
                phone_number("956 000 444", None),
            ],
            emails: vec![
                email("ana@example.org", Some(ContactEmailLabel::Home)),
                email("ana@harbour.example", Some(ContactEmailLabel::Work)),
                email("ana@club.example", Some(ContactEmailLabel::Other)),
                email("ana@else.example", None),
            ],
            note: Some("met at the harbour".to_owned()),
            organization: Some("Harbour Ltd".to_owned()),
            favorite: false,
            is_me: false,
            photo_data_url: None,
        }
    );
    // The types are the ones GNOME Contacts and Evolution show these labels for.
    assert_eq!(
        phone.stored("pas-id-1"),
        card(&[
            "VERSION:3.0",
            "FN:Ana García",
            "N:García;Ana;;;",
            "TEL;TYPE=CELL:+34 612 345 678",
            "TEL;TYPE=HOME,VOICE:956 000 111",
            "TEL;TYPE=WORK,VOICE:956 000 222",
            "TEL;TYPE=VOICE:956 000 333",
            "TEL:956 000 444",
            "EMAIL;TYPE=HOME:ana@example.org",
            "EMAIL;TYPE=WORK:ana@harbour.example",
            "EMAIL;TYPE=OTHER:ana@club.example",
            "EMAIL:ana@else.example",
            "NOTE:met at the harbour",
            "ORG:Harbour Ltd",
            "UID:pas-id-1",
            "REV:2026-12-10T18:00:00Z(1)",
        ])
    );
    assert_eq!(phone.calls(), ["Open", "CreateContacts 0", "Close"]);
    // What was saved reads back the same.
    let read = phone
        .contact(ContactsCommand::Get {
            id: "pas-id-1".to_owned(),
        })
        .await;
    assert_eq!(read, contact);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_contact_may_be_a_number_or_an_address_without_a_name() {
    let phone = phone().await;

    let contact = phone
        .contact(ContactsCommand::Create {
            name: String::new(),
            phones: vec![mobile("+34 612 345 678")],
            emails: Vec::new(),
            note: Some("   ".to_owned()),
            organization: None,
            favorite: false,
            is_me: false,
        })
        .await;

    assert_eq!(contact.name, "");
    assert_eq!(contact.note, None);
    assert_eq!(
        phone.stored("pas-id-1"),
        card(&[
            "VERSION:3.0",
            "TEL;TYPE=CELL:+34 612 345 678",
            "UID:pas-id-1",
            "REV:2026-12-10T18:00:00Z(1)",
        ])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_sorts_by_name_and_tells_how_many_there_are() {
    let phone = phone().await;
    for (name, number) in [
        ("émile Zola", "+33 1 00 00 00 01"),
        ("Zoë Åkesson", "+46 8 000 002"),
        ("ana García", "+34 612 345 678"),
        ("", "+34 600 000 004"),
        ("Ben Okafor", "+44 20 7946 0018"),
    ] {
        phone.contacts(named(name, number)).await.unwrap();
    }

    let (contacts, total) = phone.list(None, None).await;
    let (first, first_total) = phone.list(None, Some(2)).await;

    let names: Vec<_> = contacts
        .iter()
        .map(|contact| contact.name.as_str())
        .collect();
    // Capitals do not count, letters beyond ASCII come after `z`, and a contact without a name
    // comes last.
    assert_eq!(
        names,
        ["ana García", "Ben Okafor", "Zoë Åkesson", "émile Zola", ""]
    );
    assert_eq!(total, 5);
    assert_eq!(
        contacts[0],
        ContactSummary {
            id: "pas-id-3".to_owned(),
            name: "ana García".to_owned(),
            phones: vec![mobile("+34 612 345 678")],
            emails: Vec::new(),
            organization: None,
            favorite: false,
            is_me: false,
            photo_data_url: None,
        }
    );
    // A limit cuts the list and still tells how many there are.
    assert_eq!(first, contacts[..2]);
    assert_eq!(first_total, 5);
    let listing = format!("GetContactList {EVERY_CONTACT}");
    assert_eq!(
        phone.calls()[phone.calls().len() - 6..],
        [
            "Open",
            listing.as_str(),
            "Close",
            "Open",
            listing.as_str(),
            "Close"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_query_finds_contacts_by_name_email_address_and_phone_number() {
    let phone = phone().await;
    phone.seed(&[
        card(&[
            "VERSION:3.0",
            "UID:a",
            "FN:Ana García",
            "TEL;TYPE=CELL:+34 612 345 678",
            "EMAIL:Ana.Garcia@Harbour.example",
        ]),
        card(&[
            "VERSION:3.0",
            "UID:b",
            "FN:Ben Okafor",
            "TEL;TYPE=HOME,VOICE:(020) 7946-0018",
            "EMAIL:ben@example.org",
        ]),
        card(&[
            "VERSION:3.0",
            "UID:c",
            "FN:Garcíarena Club",
            "TEL:0170 1234567",
        ]),
    ]);

    // A name, whatever its capitals, also beyond ASCII.
    assert_eq!(
        phone.found("GARCÍA").await,
        ["Ana García", "Garcíarena Club"]
    );
    assert_eq!(phone.found("  okafor ").await, ["Ben Okafor"]);
    // An email address.
    assert_eq!(phone.found("harbour.EXAMPLE").await, ["Ana García"]);
    assert_eq!(phone.found("@example.org").await, ["Ben Okafor"]);
    // A phone number however it is written: without its country code, with `00`, with other
    // signs between its digits.
    assert_eq!(phone.found("612345678").await, ["Ana García"]);
    assert_eq!(phone.found("(612) 345-678").await, ["Ana García"]);
    assert_eq!(phone.found("0034 612 345 678").await, ["Ana García"]);
    assert_eq!(phone.found("+34612345678").await, ["Ana García"]);
    assert_eq!(phone.found("+44 20 7946 0018").await, ["Ben Okafor"]);
    assert_eq!(phone.found("02079460018").await, ["Ben Okafor"]);
    assert_eq!(phone.found("+49 170 1234567").await, ["Garcíarena Club"]);
    assert_eq!(phone.found("0170/123.45.67").await, ["Garcíarena Club"]);
    // The digits a person remembers of a number.
    assert_eq!(phone.found("7946").await, ["Ben Okafor"]);
    // Another country's number with the same digits after its code is another phone.
    assert!(phone.found("+33 612 345 678").await.is_empty());
    assert!(phone.found("612 345 679").await.is_empty());
    assert!(phone.found("nobody").await.is_empty());
    // A blank query narrows nothing.
    assert_eq!(phone.list(Some("   "), None).await.1, 3);
    assert_eq!(phone.list(Some("garcía"), Some(1)).await.1, 2);
}

#[test]
fn numbers_written_differently_are_the_same_phone() {
    for (one, other) in [
        ("+34 612 345 678", "612345678"),
        ("+34 612 345 678", "+34612345678"),
        ("+34 612 345 678", "0034 612 345 678"),
        ("+34 (612) 345-678", "612.345.678"),
        ("0170 1234567", "+49 170 1234567"),
        ("0170 1234567", "170 1234567"),
        ("(+49) 170 1234567", "0049 170 1234567"),
        // Italy keeps the zero after its country code.
        ("06 1234 5678", "+39 06 1234 5678"),
        ("+1 (212) 555-0134", "212-555-0134"),
        ("112", "112"),
    ] {
        assert!(contacts::same_number(one, other), "{one} and {other}");
        assert!(contacts::same_number(other, one), "{other} and {one}");
    }
    for (one, other) in [
        ("+34 612 345 678", "+33 612 345 678"),
        ("+34 612 345 678", "612 345 679"),
        // The same digits after another area code.
        ("212 555 0134", "415 555 0134"),
        // More than a country code stands before the shorter number.
        ("+1 212 555 0134", "555 0134"),
        ("612 345 678", "345 678"),
        ("+34 612 345 678", "ana"),
        ("", ""),
    ] {
        assert!(!contacts::same_number(one, other), "{one} and {other}");
        assert!(!contacts::same_number(other, one), "{other} and {one}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn get_reads_a_card_another_app_saved() {
    let phone = phone().await;
    phone.seed(&[card(&[
        "VERSION:3.0",
        "UID:pas-id-3",
        "REV:2026-11-02T09:15:00Z(3)",
        "FN:Jörg Müller\\, Sr.",
        "N:Müller;Jörg;;;Sr.",
        // vCard 2.1 wrote a type bare.
        "TEL;CELL:0170 1234567",
        "item1.TEL;type=home;type=voice:(030) 555 01 02",
        "TEL;TYPE=FAX:030 555 01 03",
        "TEL;X-EVOLUTION-UI-SLOT=4:112233",
        "TEL:",
        "EMAIL;TYPE=INTERNET,PREF:joerg@example.org",
        "EMAIL;TYPE=PERSONAL:j@home.example",
        "ORG:Müller & Söhne;Werkstatt",
        "NOTE:Line one\\nline two\\; with\\, signs and a long tail that the address boo",
        " k folded here",
        "PHOTO;VALUE=uri:file:///home/mobian/photos/pas-id-3.jpg",
    ])]);

    let contact = phone
        .contact(ContactsCommand::Get {
            id: "pas-id-3".to_owned(),
        })
        .await;

    assert_eq!(
        contact,
        Contact {
            id: "pas-id-3".to_owned(),
            name: "Jörg Müller, Sr.".to_owned(),
            phones: vec![
                mobile("0170 1234567"),
                phone_number("(030) 555 01 02", Some(ContactPhoneLabel::Home)),
                phone_number("030 555 01 03", Some(ContactPhoneLabel::Other)),
                phone_number("112233", None),
            ],
            emails: vec![
                email("joerg@example.org", None),
                email("j@home.example", Some(ContactEmailLabel::Home)),
            ],
            note: Some(
                "Line one\nline two; with, signs and a long tail that the address book folded here"
                    .to_owned()
            ),
            organization: Some("Müller & Söhne".to_owned()),
            favorite: false,
            is_me: false,
            photo_data_url: None,
        }
    );
    assert_eq!(phone.calls(), ["Open", "GetContact pas-id-3", "Close"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_replaces_its_fields_and_leaves_every_other_line_of_the_card_as_it_was() {
    let phone = phone().await;
    phone.seed(&[card(&[
        "VERSION:3.0",
        "UID:pas-id-7",
        "REV:2026-11-02T09:15:00Z(3)",
        "FN:Ana García",
        "N:García;Ana;María;Dr.;",
        "X-EVOLUTION-FILE-AS:García\\, Ana",
        "PHOTO;VALUE=uri:file:///home/mobian/.local/share/evolution/addressbook/syst",
        " em/photos/pas-id-7_5fphoto-file-name.jpg",
        "ADR;TYPE=HOME:;;Calle del Puerto 3;Cádiz;;11001;España",
        "TEL;X-EVOLUTION-UI-SLOT=1;TYPE=CELL:+34 612 345 678",
        "TEL;TYPE=WORK,VOICE:+34 956 000 111",
        "EMAIL;X-EVOLUTION-UI-SLOT=1;TYPE=WORK:ana@harbour.example",
        "BDAY:1984-03-09",
        "ORG:Harbour Ltd;Pilots",
        "NOTE:met at the harbour",
        "CATEGORIES:Sailing,Work",
        "X-PHONE-RINGTONE:waves",
    ])]);

    let contact = phone
        .contact(ContactsCommand::Update {
            id: "pas-id-7".to_owned(),
            name: "Ana García".to_owned(),
            phones: vec![
                mobile("+34 612 345 678"),
                phone_number("+34 699 000 111", Some(ContactPhoneLabel::Work)),
            ],
            emails: Vec::new(),
            note: Some("moved to Cádiz; call after 18:00".to_owned()),
            organization: Some("Harbour Ltd".to_owned()),
            favorite: false,
            is_me: false,
        })
        .await;

    assert_eq!(
        contact,
        Contact {
            id: "pas-id-7".to_owned(),
            name: "Ana García".to_owned(),
            phones: vec![
                mobile("+34 612 345 678"),
                phone_number("+34 699 000 111", Some(ContactPhoneLabel::Work)),
            ],
            emails: Vec::new(),
            note: Some("moved to Cádiz; call after 18:00".to_owned()),
            organization: Some("Harbour Ltd".to_owned()),
            favorite: false,
            is_me: false,
            photo_data_url: None,
        }
    );
    // The name, the kept number and the organization read the same, so their lines stay as
    // they came: the name's parts, the number's own parameter, the organization's department.
    assert_eq!(
        phone.stored("pas-id-7"),
        card(&[
            "VERSION:3.0",
            "UID:pas-id-7",
            "REV:2026-11-02T09:15:00Z(3)",
            "FN:Ana García",
            "N:García;Ana;María;Dr.;",
            "X-EVOLUTION-FILE-AS:García\\, Ana",
            "PHOTO;VALUE=uri:file:///home/mobian/.local/share/evolution/addressbook/syst",
            " em/photos/pas-id-7_5fphoto-file-name.jpg",
            "ADR;TYPE=HOME:;;Calle del Puerto 3;Cádiz;;11001;España",
            "TEL;X-EVOLUTION-UI-SLOT=1;TYPE=CELL:+34 612 345 678",
            "TEL;TYPE=WORK,VOICE:+34 699 000 111",
            "BDAY:1984-03-09",
            "ORG:Harbour Ltd;Pilots",
            "NOTE:moved to Cádiz\\; call after 18:00",
            "CATEGORIES:Sailing,Work",
            "X-PHONE-RINGTONE:waves",
        ])
    );
    assert_eq!(
        phone.calls(),
        ["Open", "GetContact pas-id-7", "ModifyContacts 0", "Close"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn update_renames_a_contact_and_takes_out_what_is_left_out() {
    let phone = phone().await;
    phone.seed(&[card(&[
        "VERSION:3.0",
        "UID:pas-id-7",
        "FN:Ana García",
        "N:García;Ana;María;Dr.;",
        "TEL;TYPE=CELL:+34 612 345 678",
        "ORG:Harbour Ltd;Pilots",
        "NOTE:met at the harbour",
        "X-PHONE-RINGTONE:waves",
    ])]);

    let contact = phone
        .contact(ContactsCommand::Update {
            id: "pas-id-7".to_owned(),
            name: "Ana García López".to_owned(),
            phones: Vec::new(),
            emails: vec![email("ana@example.org", None)],
            note: None,
            organization: Some("Cádiz Pilots".to_owned()),
            favorite: false,
            is_me: false,
        })
        .await;

    assert_eq!(contact.name, "Ana García López");
    assert_eq!(contact.note, None);
    assert_eq!(
        phone.stored("pas-id-7"),
        card(&[
            "VERSION:3.0",
            "UID:pas-id-7",
            "FN:Ana García López",
            "N:López;Ana García;;;",
            "ORG:Cádiz Pilots",
            "X-PHONE-RINGTONE:waves",
            "EMAIL:ana@example.org",
        ])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn text_with_commas_semicolons_line_breaks_and_other_alphabets_is_saved_whole() {
    let phone = phone().await;
    let note = "Gate code: 4711\nBack door; ring twice, then wait\\knock\r\nΚαλημέρα, 你好; مرحبا";
    let long = "Ω, ".repeat(60);

    let contact = phone
        .contact(ContactsCommand::Create {
            name: "María José Núñez".to_owned(),
            phones: vec![mobile("+34 (956) 12-34-56")],
            emails: vec![email("maría@example.org", None)],
            note: Some(note.to_owned()),
            organization: Some("Núñez, Hijos; Cía.".to_owned()),
            favorite: false,
            is_me: false,
        })
        .await;
    let comma = phone
        .contact(ContactsCommand::Create {
            name: "Okafor, Ben".to_owned(),
            phones: Vec::new(),
            emails: Vec::new(),
            note: Some(long.clone()),
            organization: None,
            favorite: false,
            is_me: false,
        })
        .await;

    assert_eq!(
        phone.stored("pas-id-1"),
        card(&[
            "VERSION:3.0",
            "FN:María José Núñez",
            "N:Núñez;María José;;;",
            "TEL;TYPE=CELL:+34 (956) 12-34-56",
            "EMAIL:maría@example.org",
            "NOTE:Gate code: 4711\\nBack door\\; ring twice\\, then wait\\\\knock\\nΚαλημ",
            " έρα\\, 你好\\; مرحبا",
            "ORG:Núñez\\, Hijos\\; Cía.",
            "UID:pas-id-1",
            "REV:2026-12-10T18:00:00Z(1)",
        ])
    );
    let stored = phone.stored("pas-id-2");
    assert!(stored.contains("FN:Okafor\\, Ben\r\n"), "{stored}");
    // A long line is folded inside vCard's width and never inside a character.
    assert!(stored.lines().all(|line| line.len() <= 75), "{stored}");
    assert!(stored.lines().count() > 6, "{stored}");
    // What the address book now holds reads back as it was sent; a line break is one sign.
    for (saved, note) in [
        (contact, note.replace("\r\n", "\n")),
        (comma, long.trim().to_owned()),
    ] {
        let read = phone
            .contact(ContactsCommand::Get {
                id: saved.id.clone(),
            })
            .await;
        assert_eq!(read, saved);
        assert_eq!(read.note, Some(note));
    }
    let (found, _) = phone.list(Some("núñez"), None).await;
    assert_eq!(found[0].name, "María José Núñez");
    assert_eq!(found[0].emails, [email("maría@example.org", None)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_takes_the_contact_out_of_the_address_book() {
    let phone = phone().await;
    phone
        .contacts(named("Ana García", "+34 612 345 678"))
        .await
        .unwrap();
    phone
        .contacts(named("Ben Okafor", "+44 20 7946 0018"))
        .await
        .unwrap();

    let deleted = phone
        .contacts(ContactsCommand::Delete {
            id: "pas-id-1".to_owned(),
        })
        .await
        .unwrap();

    assert_eq!(
        deleted,
        ContactsResult::Deleted {
            id: "pas-id-1".to_owned()
        }
    );
    assert_eq!(phone.found("").await, ["Ben Okafor"]);
    assert!(phone
        .calls()
        .contains(&"RemoveContacts pas-id-1 0".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_id_the_address_book_does_not_have_is_not_found() {
    let phone = phone().await;
    phone
        .contacts(named("Ana García", "+34 612 345 678"))
        .await
        .unwrap();
    let id = || "pas-id-9".to_owned();

    let get = phone.contacts(ContactsCommand::Get { id: id() }).await;
    let update = phone
        .contacts(ContactsCommand::Update {
            id: id(),
            name: "Ana".to_owned(),
            phones: Vec::new(),
            emails: Vec::new(),
            note: None,
            organization: None,
            favorite: false,
            is_me: false,
        })
        .await;
    let delete = phone.contacts(ContactsCommand::Delete { id: id() }).await;

    for refused in [get, update, delete] {
        assert_eq!(code(refused.unwrap_err()), not_found());
    }
    assert_eq!(phone.found("").await, ["Ana García"]);
    // An id no address book gives is answered without asking it.
    let asked = phone.calls().len();
    for id in ["", "pas-id-1\n", "pas\0id"] {
        let refused = phone
            .contacts(ContactsCommand::Get { id: id.to_owned() })
            .await;
        assert_eq!(code(refused.unwrap_err()), not_found(), "{id:?}");
    }
    assert_eq!(phone.calls().len(), asked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_contact_that_went_while_it_was_changed_is_not_found() {
    let phone = phone().await;
    // The card names another id than the one it is stored under, as if the contact had been
    // deleted and its id reused between the read and the write.
    phone.world.get().cards.push((
        "pas-id-1".to_owned(),
        card(&["VERSION:3.0", "UID:pas-id-gone", "FN:Ana García"]),
    ));

    let refused = phone
        .contacts(ContactsCommand::Update {
            id: "pas-id-1".to_owned(),
            name: "Ana".to_owned(),
            phones: Vec::new(),
            emails: Vec::new(),
            note: None,
            organization: None,
            favorite: false,
            is_me: false,
        })
        .await;

    assert_eq!(code(refused.unwrap_err()), not_found());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_contact_nobody_could_find_again_is_refused_before_the_address_book_is_asked() {
    let phone = phone().await;
    let create = |name: &str, phones: Vec<ContactPhone>, emails: Vec<ContactEmail>| {
        ContactsCommand::Create {
            name: name.to_owned(),
            phones,
            emails,
            note: Some("a note alone is no contact".to_owned()),
            organization: Some("Harbour Ltd".to_owned()),
            favorite: false,
            is_me: false,
        }
    };
    let nothing = refusal(
        "contacts_invalid",
        "A contact needs a name, a phone number or an email address. Send at least one of them.",
    );
    let blank_entry = refusal(
        "contacts_invalid",
        "A phone entry needs its number and an email entry its address. Fill each one in or leave the entry out.",
    );
    let control = refusal(
        "contacts_invalid",
        "A contact's text cannot hold control characters. Send it as plain text.",
    );

    for (command, expected) in [
        (create("", Vec::new(), Vec::new()), &nothing),
        (create("  \t ", Vec::new(), Vec::new()), &nothing),
        (create("Ana", vec![mobile("  ")], Vec::new()), &blank_entry),
        (
            create("Ana", Vec::new(), vec![email("", None)]),
            &blank_entry,
        ),
        (create("Ana\u{0}García", Vec::new(), Vec::new()), &control),
        (
            create("Ana", vec![mobile("+34 612\u{1b}345 678")], Vec::new()),
            &control,
        ),
        (
            ContactsCommand::Update {
                id: "pas-id-1".to_owned(),
                name: String::new(),
                phones: Vec::new(),
                emails: Vec::new(),
                note: None,
                organization: None,
                favorite: false,
                is_me: false,
            },
            &nothing,
        ),
    ] {
        let refused = phone.contacts(command).await.unwrap_err();
        assert_eq!(&code(refused), expected);
    }
    let limit = refusal(
        "contacts_limit_invalid",
        "A list holds 1 to 2000 contacts. Send a limit in that range, and a query to narrow the list.",
    );
    for out_of_range in [0, 2001] {
        let refused = phone
            .contacts(ContactsCommand::List {
                query: None,
                limit: Some(out_of_range),
                offset: None,
            })
            .await
            .unwrap_err();
        assert_eq!(code(refused), limit, "{out_of_range}");
    }
    assert!(phone.calls().is_empty(), "{:?}", phone.calls());
    assert_eq!(phone.list(None, Some(2000)).await.1, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_evolution_data_server_has_no_address_book() {
    let server = machine_with(Eds::Missing, |_| {}).await;

    let list = server
        .contacts(ContactsCommand::List {
            query: None,
            limit: None,
            offset: None,
        })
        .await;
    let create = server
        .contacts(named("Ana García", "+34 612 345 678"))
        .await;

    for refused in [list, create] {
        assert_eq!(
            code(refused.unwrap_err()),
            refusal(
                "contacts_absent",
                "This machine has no address book: evolution-data-server is not installed for the kernel's user. That is normal for a server; contacts are kept on a phone or a desktop.",
            )
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_evolution_data_server_without_its_local_address_book_says_so() {
    let desktop = machine_with(Eds::NoAddressBook, |_| {}).await;

    let refused = desktop
        .contacts(ContactsCommand::List {
            query: None,
            limit: None,
            offset: None,
        })
        .await;

    assert_eq!(
        code(refused.unwrap_err()),
        refusal(
            "contacts_absent",
            "evolution-data-server keeps no address book on this machine for the kernel's user. Open the phone's contacts app once so that it is set up, then try again.",
        )
    );
    assert!(desktop.calls().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_a_session_bus_names_the_missing_bus() {
    let temp = TestTempDir::new("device-contacts-no-bus");
    let services = DeviceServices::new(DeviceEnvironment::without_buses(temp.path()));

    let refused = services
        .handle(DeviceCommand::Contacts(ContactsCommand::List {
            query: None,
            limit: None,
            offset: None,
        }))
        .await;

    assert_eq!(
        code(refused.unwrap_err()),
        refusal(
            "device_bus_unavailable",
            "This machine has no D-Bus session bus."
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_address_book_that_never_answers_ends_the_request() {
    let phone = machine_with(Eds::Phone, |waits| {
        waits.call = Duration::from_millis(300);
    })
    .await;
    phone.world.get().hangs = true;

    let refused = phone
        .contacts(ContactsCommand::List {
            query: None,
            limit: None,
            offset: None,
        })
        .await;

    assert_eq!(
        code(refused.unwrap_err()),
        refusal(
            "contacts_unavailable",
            "evolution-data-server did not answer in time. Try again."
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_of_the_address_books_own_is_told_in_plain_words() {
    let phone = phone().await;
    phone.world.get().refuses_changes = true;
    let log = crate::logging::capture::start();

    let refused = phone.contacts(named("Ana García", "+34 612 345 678")).await;

    // Its own words may quote a contact, so they are in no answer.
    assert_eq!(
        code(refused.unwrap_err()),
        refusal(
            "contacts_refused",
            "evolution-data-server refused that; the kernel's log names its reason. Try again."
        )
    );
    // The log names the refusal and holds none of its words, nor the contact.
    let records = log.records();
    assert!(
        logged(
            &log,
            "evolution-data-server refused a contacts request",
            "org.gtk.GDBus.UnmappedGError.Quark._e_2dclient_2derror_2dquark.Code8"
        ),
        "{records:?}"
    );
    for private in ["cannot save", "Ana García", "612 345 678"] {
        let leaked: Vec<_> = records
            .iter()
            .filter(|record| record.starts_with("daemon.device ") && record.contains(private))
            .collect();
        assert!(leaked.is_empty(), "{leaked:?}");
    }
    // The address book is let go of after a refusal too.
    assert_eq!(phone.calls(), ["Open", "CreateContacts 0", "Close"]);
}

/// Whether the watch hears of a change within ten seconds.
async fn heard(watch: &mut PanelWatch) -> bool {
    tokio::time::timeout(Duration::from_secs(10), watch.changed())
        .await
        .is_ok()
}

/// The address book telling its views of a change, as it does whoever made it.
async fn view_says(machine: &Machine, signal: &str, contacts: &[&str]) {
    machine._eds[2]
        .emit_signal(None::<&str>, VIEW_PATH, VIEW, signal, &(contacts,))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_contacts_panel_hears_the_address_book_change_whoever_changed_it() {
    let machine = phone().await;
    let contacts = Followed::Area(DeviceArea::Contacts);
    assert!(
        machine.calls().is_empty(),
        "nobody watches: EDS is not asked"
    );

    let mut watch = machine.services.follow(contacts);
    for _ in 0..500 {
        if machine.calls().iter().any(|call| call == "View.Start") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        machine.calls(),
        [
            "Open".to_owned(),
            format!("GetView {EVERY_CONTACT}"),
            // No flag: the view does not first send every contact there is.
            "View.SetFlags 0".to_owned(),
            "View.Start".to_owned(),
        ]
    );

    // The view is there: what changed while it was made is said once.
    assert!(heard(&mut watch).await);
    tokio::time::sleep(Duration::from_millis(900)).await;

    // The phone's own contacts app adds one, changes one and removes one.
    let ana = card(&["VERSION:3.0", "UID:pas-id-1", "FN:Ana García"]);
    for (signal, contact) in [
        ("ObjectsAdded", ana.as_str()),
        ("ObjectsModified", ana.as_str()),
        ("ObjectsRemoved", "pas-id-1"),
    ] {
        let mark = machine.services.contacts_mark();
        view_says(&machine, signal, &[contact]).await;
        assert!(heard(&mut watch).await, "{signal}");
        assert_ne!(machine.services.contacts_mark(), mark, "{signal}");
        tokio::time::sleep(Duration::from_millis(900)).await;
    }

    // What the view reports while it loads is no change.
    machine._eds[2]
        .emit_signal(None::<&str>, VIEW_PATH, VIEW, "Complete", &("", ""))
        .await
        .unwrap();
    let nothing = tokio::time::timeout(Duration::from_secs(2), watch.changed()).await;
    assert!(nothing.is_err());

    // A contact saved through the kernel is said at once, whatever EDS tells its views.
    machine
        .contact(named("Ben Okafor", "+34 600 111 222"))
        .await;
    assert!(heard(&mut watch).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_paginates_with_offset_and_next_offset() {
    let phone = phone().await;
    for (name, number) in [
        ("Alice", "+1 555 0101"),
        ("Bob", "+1 555 0102"),
        ("Cara", "+1 555 0103"),
        ("Dan", "+1 555 0104"),
        ("Eve", "+1 555 0105"),
    ] {
        phone.contacts(named(name, number)).await.unwrap();
    }

    let (page1, total1, next1) = phone.list_page(None, Some(2), None).await;
    assert_eq!(total1, 5);
    assert_eq!(next1, Some(2));
    assert_eq!(
        page1.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["Alice", "Bob"]
    );

    let (page2, total2, next2) = phone.list_page(None, Some(2), next1).await;
    assert_eq!(total2, 5);
    assert_eq!(next2, Some(4));
    assert_eq!(
        page2.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["Cara", "Dan"]
    );

    let (page3, total3, next3) = phone.list_page(None, Some(2), next2).await;
    assert_eq!(total3, 5);
    assert_eq!(next3, None);
    assert_eq!(
        page3.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["Eve"]
    );

    let (past_end, total4, next4) = phone.list_page(None, Some(2), Some(50)).await;
    assert_eq!(total4, 5);
    assert_eq!(next4, None);
    assert!(past_end.is_empty());

    // Exact page boundary leaves next_offset None.
    let (all, total5, next5) = phone.list_page(None, Some(5), Some(0)).await;
    assert_eq!(total5, 5);
    assert_eq!(all.len(), 5);
    assert_eq!(next5, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn favorite_gnome_interop_and_atomic_single_my_card() {
    let phone = phone().await;
    // Seed contacts saved by GNOME Contacts / Evolution with lowercase/uppercase flags.
    phone.seed(&[
        card(&[
            "VERSION:3.0",
            "UID:gnome-fav",
            "FN:Gnome Star",
            "TEL;TYPE=CELL:+1 555 0120",
            "X-FOLKS-FAVOURITE:TRUE",
        ]),
        card(&[
            "VERSION:3.0",
            "UID:evo-fav",
            "FN:Evolution Star",
            "TEL;TYPE=CELL:+1 555 0121",
            "X-EVOLUTION-STARRED:true",
        ]),
    ]);

    let (list, _) = phone.list(None, None).await;
    assert!(list.iter().find(|c| c.id == "gnome-fav").unwrap().favorite);
    assert!(list.iter().find(|c| c.id == "evo-fav").unwrap().favorite);

    // Unstarring an Evolution-starred contact removes both favorite markers.
    let unstarred = phone
        .contact(ContactsCommand::Update {
            id: "evo-fav".to_owned(),
            name: "Evolution Star".to_owned(),
            phones: vec![mobile("+1 555 0121")],
            emails: Vec::new(),
            note: None,
            organization: None,
            favorite: false,
            is_me: false,
        })
        .await;
    assert!(!unstarred.favorite);
    assert!(!phone.stored("evo-fav").contains("X-EVOLUTION-STARRED"));
    assert!(!phone.stored("evo-fav").contains("X-FOLKS-FAVOURITE"));

    // Creating a contact with favorite + is_me writes X-FOLKS-FAVOURITE:true and X-CHARIOX-MY-CARD:true.
    let first_me = phone
        .contact(ContactsCommand::Create {
            name: "Owner One".to_owned(),
            phones: vec![mobile("+1 555 0122")],
            emails: Vec::new(),
            note: None,
            organization: Some("Chariox".to_owned()),
            favorite: true,
            is_me: true,
        })
        .await;
    assert!(first_me.favorite);
    assert!(first_me.is_me);
    assert!(phone
        .stored(&first_me.id)
        .contains("X-FOLKS-FAVOURITE:true\r\n"));
    assert!(phone
        .stored(&first_me.id)
        .contains("X-CHARIOX-MY-CARD:true\r\n"));

    // Creating a SECOND contact with is_me: true atomically clears X-CHARIOX-MY-CARD on the first.
    let second_me = phone
        .contact(ContactsCommand::Create {
            name: "Owner Two".to_owned(),
            phones: vec![mobile("+1 555 0123")],
            emails: Vec::new(),
            note: None,
            organization: None,
            favorite: false,
            is_me: true,
        })
        .await;
    assert!(second_me.is_me);
    assert!(!phone.stored(&first_me.id).contains("X-CHARIOX-MY-CARD"));
    assert!(phone
        .stored(&second_me.id)
        .contains("X-CHARIOX-MY-CARD:true\r\n"));

    // Updating a third contact with is_me: true atomically clears second_me.
    let third_me = phone
        .contact(ContactsCommand::Update {
            id: "gnome-fav".to_owned(),
            name: "Gnome Star".to_owned(),
            phones: vec![mobile("+1 555 0120")],
            emails: Vec::new(),
            note: None,
            organization: None,
            favorite: true,
            is_me: true,
        })
        .await;
    assert!(third_me.is_me);
    assert!(!phone.stored(&second_me.id).contains("X-CHARIOX-MY-CARD"));
    let (all, _) = phone.list(None, None).await;
    let me_ids: Vec<&str> = all
        .iter()
        .filter(|c| c.is_me)
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(me_ids, ["gnome-fav"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iphone_icloud_and_android_vcard_preview_import_merge_and_undo() {
    use crate::local::ContactImportAction;

    let phone = phone().await;
    // Tiny valid JPEG and PNG headers.
    let jpeg_b64 = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkS";
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    // Existing EDS contact with extra lines (ADR, BDAY, X-PHONE-RINGTONE) that must survive merge.
    let existing_ana = card(&[
        "VERSION:3.0",
        "UID:pas-id-existing",
        "FN:Ana García",
        "N:García;Ana;;;",
        "TEL;TYPE=CELL:+44 7700 900101",
        "EMAIL;TYPE=HOME:ana@example.org",
        "ADR;TYPE=HOME:;;Calle del Puerto 3;Cádiz;;11001;España",
        "BDAY:1984-03-09",
        "X-PHONE-RINGTONE:waves",
    ]);
    let existing_unchanged = card(&[
        "VERSION:3.0",
        "UID:pas-id-same",
        "FN:Clara Diaz",
        "TEL;TYPE=CELL:+44 7700 900103",
        "EMAIL:clara@example.org",
    ]);
    phone.seed(&[existing_ana.clone(), existing_unchanged.clone()]);

    // Real iPhone/iCloud 3.0 + Android 2.1 + vCard 4.0 + within-file duplicate + blank card.
    let vcf = format!(
        "\u{FEFF}BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
PRODID:-//Apple Inc.//iPhone OS 18.0//EN\r\n\
UID:icloud-ana-001\r\n\
FN:Ana G.\r\n\
item1.TEL;type=pref:07700 900101\r\n\
item1.X-ABLabel:_$!<Mobile>!$_\r\n\
item2.TEL:+44 20 7946 0102\r\n\
item2.X-ABLabel:_$!<Work>!$_\r\n\
item3.EMAIL;type=INTERNET:ANA@EXAMPLE.ORG\r\n\
item3.X-ABLabel:_$!<Home>!$_\r\n\
item4.EMAIL:ana@harbour.example\r\n\
item4.X-ABLabel:_$!<Work>!$_\r\n\
ORG:Harbour Ltd;Pilots\r\n\
NOTE:from iCloud\r\n\
X-FOLKS-FAVOURITE:true\r\n\
PHOTO;ENCODING=b;TYPE=JPEG:{jpeg_b64}\r\n\
END:VCARD\r\n\
\r\n\
BEGIN:VCARD\r\n\
VERSION:2.1\r\n\
N;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:M=C3=BCller;J=C3=B6rg;;;\r\n\
FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:J=C3=B6rg=\r\n\
=20M=C3=BCller\r\n\
TEL;CELL:+44 7700 900104\r\n\
BDAY:1979-11-02\r\n\
PHOTO;ENCODING=BASE64;JPEG:\r\n\
/9j/4AAQSkZJRgABAQAAAQABAAD/\r\n\
2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkS\r\n\
\r\n\
END:VCARD\r\n\
BEGIN:VCARD\r\n\
VERSION:4.0\r\n\
FN:Jörg Müller\r\n\
TEL;TYPE=cell,voice;VALUE=uri:tel:07700 900104\r\n\
EMAIL;TYPE=work:joerg@werkstatt.example\r\n\
END:VCARD\r\n\
BEGIN:VCARD\r\n\
VERSION:4.0\r\n\
FN:Elena Vance\r\n\
TEL;TYPE=cell,voice;VALUE=uri:tel:+1-555-0100\r\n\
PHOTO:data:image/png;base64,{png_b64}\r\n\
END:VCARD\r\n\
BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
FN:Clara Diaz\r\n\
TEL;TYPE=CELL:+44 7700 900103\r\n\
EMAIL:clara@example.org\r\n\
END:VCARD\r\n\
BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
NOTE:empty contact should be skipped\r\n\
END:VCARD\r\n"
    );

    // 1. Dry-run preview mutates nothing and reports accurate counts and merge targets.
    let calls_before = phone.calls().len();
    let preview = phone
        .contacts(ContactsCommand::PreviewImport {
            vcard_text: Some(vcf.clone()),
            path: None,
        })
        .await
        .unwrap();
    let ContactsResult::ImportPreview {
        total_in_file,
        new_count,
        merge_count,
        unchanged_count,
        skipped_count,
        items,
    } = preview
    else {
        panic!("expected ImportPreview");
    };
    assert_eq!(total_in_file, 6);
    assert_eq!(new_count, 2); // Jörg + Elena
    assert_eq!(merge_count, 2); // Ana (existing) + second Jörg (within-file dedupe)
    assert_eq!(unchanged_count, 1); // Clara
    assert_eq!(skipped_count, 1); // blank note-only card
    assert_eq!(items.len(), 5);
    assert_eq!(items[0].action, ContactImportAction::Merge);
    assert_eq!(items[0].existing_id.as_deref(), Some("pas-id-existing"));
    assert_eq!(items[0].existing_name.as_deref(), Some("Ana García"));
    assert!(items[0].has_photo);
    assert_eq!(items[1].action, ContactImportAction::Create);
    assert_eq!(items[1].name, "Jörg Müller");
    assert!(items[1].has_photo);
    assert_eq!(items[2].action, ContactImportAction::Merge);
    assert_eq!(items[2].existing_id, None);
    assert_eq!(items[2].existing_name.as_deref(), Some("Jörg Müller"));
    assert_eq!(items[3].action, ContactImportAction::Create);
    assert_eq!(items[3].name, "Elena Vance");
    assert!(items[3].has_photo);
    assert_eq!(items[4].action, ContactImportAction::Unchanged);
    assert_eq!(items[4].existing_id.as_deref(), Some("pas-id-same"));
    // Zero mutations during preview!
    assert_eq!(phone.stored("pas-id-existing"), existing_ana);
    assert_eq!(phone.world.get().cards.len(), 2);
    assert!(phone.calls()[calls_before..]
        .iter()
        .all(|c| !c.starts_with("Create") && !c.starts_with("Modify") && !c.starts_with("Remove")));

    // 2. Real import via inline text notifies live contacts watchers and merges cleanly.
    let mut watch = phone.services.follow(Followed::Area(DeviceArea::Contacts));
    for _ in 0..200 {
        if phone.calls().iter().any(|c| c == "View.Start") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(heard(&mut watch).await);
    tokio::time::sleep(Duration::from_millis(600)).await;

    let imported = phone
        .contacts(ContactsCommand::ImportVcard {
            vcard_text: Some(vcf),
            path: None,
        })
        .await
        .unwrap();
    let ContactsResult::Imported {
        batch_id,
        total_in_file,
        created,
        merged,
        unchanged,
        skipped,
    } = imported
    else {
        panic!("expected Imported");
    };
    assert!(batch_id.starts_with("imp-"));
    assert_eq!(total_in_file, 6);
    assert_eq!(created, 2);
    assert_eq!(merged, 2);
    assert_eq!(unchanged, 1);
    assert_eq!(skipped, 1);
    assert!(heard(&mut watch).await);

    // Existing Ana kept her name & extra lines, filled org/note/photo/favorite, and appended new phone/email.
    let ana = phone
        .contact(ContactsCommand::Get {
            id: "pas-id-existing".to_owned(),
        })
        .await;
    assert_eq!(ana.name, "Ana García");
    assert_eq!(ana.organization.as_deref(), Some("Harbour Ltd"));
    assert_eq!(ana.note.as_deref(), Some("from iCloud"));
    assert!(ana.favorite);
    assert_eq!(
        ana.photo_data_url.as_deref(),
        Some(format!("data:image/jpeg;base64,{jpeg_b64}").as_str())
    );
    assert_eq!(
        ana.phones,
        vec![
            mobile("+44 7700 900101"),
            phone_number("+44 20 7946 0102", Some(ContactPhoneLabel::Work)),
        ]
    );
    assert_eq!(
        ana.emails,
        vec![
            email("ana@example.org", Some(ContactEmailLabel::Home)),
            email("ana@harbour.example", Some(ContactEmailLabel::Work)),
        ]
    );
    let ana_raw = phone.stored("pas-id-existing");
    assert!(ana_raw.contains("ADR;TYPE=HOME:;;Calle del Puerto 3"));
    assert!(ana_raw.contains("BDAY:1984-03-09"));
    assert!(ana_raw.contains("X-PHONE-RINGTONE:waves"));
    assert!(ana_raw.contains("PHOTO;ENCODING=b;TYPE=JPEG:"));

    // Within-file duplicate Jörg merged into ONE EDS contact with both photo and work email and BDAY.
    let (all, total) = phone.list(None, None).await;
    assert_eq!(total, 4);
    let joerg_summary = all.iter().find(|c| c.name == "Jörg Müller").unwrap();
    assert_eq!(joerg_summary.phones, vec![mobile("+44 7700 900104")]);
    assert_eq!(
        joerg_summary.emails,
        vec![email(
            "joerg@werkstatt.example",
            Some(ContactEmailLabel::Work)
        )]
    );
    assert_eq!(
        joerg_summary.photo_data_url.as_deref(),
        Some(format!("data:image/jpeg;base64,{jpeg_b64}").as_str())
    );
    assert!(phone.stored(&joerg_summary.id).contains("BDAY:1979-11-02"));

    let elena_summary = all.iter().find(|c| c.name == "Elena Vance").unwrap();
    assert_eq!(elena_summary.phones, vec![mobile("+1-555-0100")]);
    assert_eq!(
        elena_summary.photo_data_url.as_deref(),
        Some(format!("data:image/png;base64,{png_b64}").as_str())
    );
    assert!(phone
        .stored(&elena_summary.id)
        .contains("PHOTO;ENCODING=b;TYPE=PNG:"));

    // 3. Undo removes both created contacts and restores Ana byte-for-byte!
    tokio::time::sleep(Duration::from_millis(600)).await;
    let undone = phone
        .contacts(ContactsCommand::UndoImport {
            batch_id: batch_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        undone,
        ContactsResult::ImportUndone {
            batch_id: batch_id.clone(),
            removed: 2,
            restored: 1,
        }
    );
    assert!(heard(&mut watch).await);
    assert_eq!(phone.world.get().cards.len(), 2);
    assert_eq!(phone.stored("pas-id-existing"), existing_ana);
    assert_eq!(phone.stored("pas-id-same"), existing_unchanged);

    // 4. Double undo is refused with contacts_not_found.
    let double_undo = phone
        .contacts(ContactsCommand::UndoImport { batch_id })
        .await
        .unwrap_err();
    assert_eq!(code(double_undo).0, "contacts_not_found");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_via_path_and_export_round_trip_yields_unchanged() {
    let phone = phone().await;

    // Reject neither or both sources.
    let neither = phone
        .contacts(ContactsCommand::PreviewImport {
            vcard_text: None,
            path: None,
        })
        .await
        .unwrap_err();
    assert_eq!(code(neither).0, "contacts_invalid");

    let both = phone
        .contacts(ContactsCommand::ImportVcard {
            vcard_text: Some("BEGIN:VCARD\r\nFN:A\r\nEND:VCARD".to_owned()),
            path: Some("/tmp/does-not-matter.vcf".to_owned()),
        })
        .await
        .unwrap_err();
    assert_eq!(code(both).0, "contacts_invalid");

    // Reject missing path.
    let missing = phone
        .contacts(ContactsCommand::ImportVcard {
            vcard_text: None,
            path: Some(
                phone
                    ._temp
                    .path()
                    .join("missing.vcf")
                    .to_string_lossy()
                    .into_owned(),
            ),
        })
        .await
        .unwrap_err();
    assert_eq!(code(missing).0, "contacts_invalid");

    // Write a Latin-1 legacy vCard 2.1 file to disk and import via `path`.
    let vcf_path = phone._temp.path().join("legacy-latin1.vcf");
    let mut raw_bytes = Vec::new();
    raw_bytes.extend_from_slice(b"BEGIN:VCARD\r\nVERSION:2.1\r\nFN:Ren");
    raw_bytes.push(0xE9); // Latin-1 'é'
    raw_bytes.extend_from_slice(
        b" Dupont\r\nTEL;CELL:+44 7700 900105\r\nEMAIL:rene@example.fr\r\nEND:VCARD\r\n",
    );
    std::fs::write(&vcf_path, &raw_bytes).unwrap();

    let imported = phone
        .contacts(ContactsCommand::ImportVcard {
            vcard_text: None,
            path: Some(vcf_path.to_string_lossy().into_owned()),
        })
        .await
        .unwrap();
    let ContactsResult::Imported { created, .. } = imported else {
        panic!("expected Imported");
    };
    assert_eq!(created, 1);

    let extra = phone
        .contact(ContactsCommand::Create {
            name: "Name Only".to_owned(),
            phones: Vec::new(),
            emails: Vec::new(),
            note: Some("no phone or email".to_owned()),
            organization: None,
            favorite: true,
            is_me: false,
        })
        .await;

    // Export all contacts.
    let exported_all = phone
        .contacts(ContactsCommand::ExportVcard { ids: None })
        .await
        .unwrap();
    let ContactsResult::Exported { vcard_text, count } = exported_all else {
        panic!("expected Exported");
    };
    assert_eq!(count, 2);
    assert!(vcard_text.contains("FN:René Dupont"));
    assert!(vcard_text.contains("FN:Name Only"));

    // Export subset by ID.
    let exported_one = phone
        .contacts(ContactsCommand::ExportVcard {
            ids: Some(vec![extra.id.clone()]),
        })
        .await
        .unwrap();
    let ContactsResult::Exported {
        vcard_text: one_text,
        count: one_count,
    } = exported_one
    else {
        panic!("expected Exported");
    };
    assert_eq!(one_count, 1);
    assert!(one_text.contains("FN:Name Only"));
    assert!(!one_text.contains("René"));

    // Re-importing the exported full .vcf yields 100% unchanged and 0 mutations!
    let reimport_preview = phone
        .contacts(ContactsCommand::PreviewImport {
            vcard_text: Some(vcard_text),
            path: None,
        })
        .await
        .unwrap();
    let ContactsResult::ImportPreview {
        total_in_file,
        new_count,
        merge_count,
        unchanged_count,
        skipped_count,
        ..
    } = reimport_preview
    else {
        panic!("expected ImportPreview");
    };
    assert_eq!(total_in_file, 2);
    assert_eq!(new_count, 0);
    assert_eq!(merge_count, 0);
    assert_eq!(unchanged_count, 2);
    assert_eq!(skipped_count, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn international_non_uri_email_and_non_ascii_photo_do_not_panic() {
    let phone = phone().await;
    // Byte 7 lands inside the third CJK character of "王小明@example.org", and byte 5 lands
    // inside the second CJK character of "照片.jpg". Neither may panic when checking URI prefixes.
    let created = phone
        .contact(ContactsCommand::Create {
            name: "王小明".to_owned(),
            phones: vec![ContactPhone {
                number: "+1 555 0108".to_owned(),
                label: Some(ContactPhoneLabel::Mobile),
            }],
            emails: vec![ContactEmail {
                address: "王小明@example.org".to_owned(),
                label: Some(ContactEmailLabel::Home),
            }],
            note: None,
            organization: None,
            favorite: false,
            is_me: false,
        })
        .await;
    assert_eq!(
        created.emails,
        [email("王小明@example.org", Some(ContactEmailLabel::Home))]
    );

    let read = phone
        .contact(ContactsCommand::Get {
            id: created.id.clone(),
        })
        .await;
    assert_eq!(read.emails, created.emails);

    let (listed, total) = phone.list(None, None).await;
    assert_eq!(total, 1);
    assert_eq!(listed[0].emails, created.emails);

    // Import preview & import with non-URI international email + unsupported non-ASCII PHOTO value.
    let vcf = concat!(
        "BEGIN:VCARD\r\n",
        "VERSION:3.0\r\n",
        "FN:陈晓华\r\n",
        "EMAIL;TYPE=WORK:陈晓华@example.org\r\n",
        "PHOTO:照片.jpg\r\n",
        "END:VCARD\r\n",
    );
    let preview = phone
        .contacts(ContactsCommand::PreviewImport {
            vcard_text: Some(vcf.to_owned()),
            path: None,
        })
        .await
        .unwrap();
    let ContactsResult::ImportPreview {
        total_in_file,
        new_count,
        items,
        ..
    } = preview
    else {
        panic!("expected ImportPreview");
    };
    assert_eq!(total_in_file, 1);
    assert_eq!(new_count, 1);
    assert_eq!(
        items[0].emails,
        [email("陈晓华@example.org", Some(ContactEmailLabel::Work))]
    );
    assert!(!items[0].has_photo);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_import_preserves_batch_on_refusal_and_succeeds_on_retry() {
    let phone = phone().await;
    let existing = phone
        .contact(ContactsCommand::Create {
            name: "Ana García".to_owned(),
            phones: vec![ContactPhone {
                number: "+1 555 0110".to_owned(),
                label: Some(ContactPhoneLabel::Mobile),
            }],
            emails: Vec::new(),
            note: Some("original note".to_owned()),
            organization: None,
            favorite: false,
            is_me: false,
        })
        .await;

    let vcf = concat!(
        "BEGIN:VCARD\r\n",
        "VERSION:3.0\r\n",
        "FN:Ana García\r\n",
        "TEL;TYPE=CELL:+1 555 0110\r\n",
        "EMAIL;TYPE=WORK:ana.merged@example.org\r\n",
        "END:VCARD\r\n",
        "BEGIN:VCARD\r\n",
        "VERSION:3.0\r\n",
        "FN:New Friend\r\n",
        "TEL;TYPE=CELL:+1 555 0111\r\n",
        "END:VCARD\r\n",
    );
    let imported = phone
        .contacts(ContactsCommand::ImportVcard {
            vcard_text: Some(vcf.to_owned()),
            path: None,
        })
        .await
        .unwrap();
    let ContactsResult::Imported {
        batch_id,
        created,
        merged,
        ..
    } = imported
    else {
        panic!("expected Imported");
    };
    assert_eq!(created, 1);
    assert_eq!(merged, 1);

    // Refuse changes during the first Undo attempt; the batch must stay recoverable.
    phone.world.get().refuses_changes = true;
    let failed = phone
        .contacts(ContactsCommand::UndoImport {
            batch_id: batch_id.clone(),
        })
        .await
        .unwrap_err();
    assert_ne!(code(failed).0, "contacts_not_found");

    // Clear the refusal and retry the same batch_id: both removal and prior-vCard restore succeed.
    phone.world.get().refuses_changes = false;
    let undone = phone
        .contacts(ContactsCommand::UndoImport {
            batch_id: batch_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        undone,
        ContactsResult::ImportUndone {
            batch_id: batch_id.clone(),
            removed: 1,
            restored: 1,
        }
    );

    let (listed, total) = phone.list(None, None).await;
    assert_eq!(total, 1);
    assert_eq!(listed[0].id, existing.id);
    let restored_contact = phone
        .contact(ContactsCommand::Get {
            id: existing.id.clone(),
        })
        .await;
    assert!(restored_contact.emails.is_empty());
    assert_eq!(restored_contact.note.as_deref(), Some("original note"));

    // Only after the successful undo is the batch consumed.
    let second = phone
        .contacts(ContactsCommand::UndoImport { batch_id })
        .await
        .unwrap_err();
    assert_eq!(code(second).0, "contacts_not_found");
}

#[tokio::test]
async fn the_exchange_adds_changes_and_removes_cards_and_leaves_one_that_moved_on() {
    use crate::durable_state::person_contacts::ContactChange;
    use crate::person_contacts::BookStep;

    let machine = phone().await;
    machine.seed(&[
        card(&["UID:a", "FN:Person A"]),
        card(&["UID:b", "FN:Person B"]),
        card(&["UID:c", "FN:Person C"]),
    ]);
    let cards = machine.services.address_book_cards().await.unwrap();
    assert_eq!(cards.len(), 3);
    let held = |name: &str| {
        cards
            .iter()
            .find(|held| held.card.contains(&format!("FN:{name}")))
            .unwrap()
    };
    let change = |name: &str, before: &str| BookStep::Change {
        uid: held(name).uid.clone(),
        contact_id: name.to_owned(),
        before: before.to_owned(),
        card: held(name).card.replace("FN:Person", "FN:Changed"),
        photo: None,
    };
    let mut agreed = Vec::new();
    machine
        .services
        .address_book_steps(
            vec![
                change("Person A", &held("Person A").card),
                // The phone's own app changed this one after it was read.
                change("Person B", "an earlier card"),
                BookStep::Remove {
                    uid: held("Person C").uid.clone(),
                    before: held("Person C").card.clone(),
                },
                BookStep::Add {
                    contact_id: "new".into(),
                    card: card(&["FN:Person N"]),
                    photo: None,
                },
            ],
            |change| {
                agreed.push(match change {
                    ContactChange::AgreeOnCard(card) => card.contact_id,
                    ContactChange::ForgetCard { .. } => "forgotten".into(),
                    _ => unreachable!("a step agrees or forgets"),
                });
                Ok(())
            },
        )
        .await
        .unwrap();
    assert_eq!(agreed, ["Person A", "forgotten", "new"]);
    let mut names: Vec<String> = machine
        .services
        .address_book_cards()
        .await
        .unwrap()
        .iter()
        .flat_map(|held| held.card.lines())
        .filter_map(|line| line.strip_prefix("FN:"))
        .map(|name| name.trim().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["Changed A", "Person B", "Person N"]);
}

/// The whole machine on this address book, as it runs.
fn running_on(
    machine: Machine,
) -> (
    crate::runtime::router::CommandRouter,
    PathBuf,
    Vec<Box<dyn std::any::Any>>,
) {
    let Machine {
        _temp,
        _bus,
        _eds,
        services,
        world: _,
    } = machine;
    let config = crate::DaemonConfig::for_tests();
    let copies = config
        .person_asset_root()
        .with_file_name("address-book-copies");
    let mut app = crate::DaemonApp::bootstrap(config).unwrap();
    app.device = Arc::new(services);
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity(
        Arc::new(tokio::sync::Mutex::new(app)),
        1,
    );
    (
        router,
        copies,
        vec![Box::new(_eds), Box::new(_bus), Box::new(_temp)],
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_caller_keeps_the_name_before_after_and_without_the_take_over() {
    use crate::local::ContactBookState;

    let machine = phone().await;
    machine.seed(&[
        card(&["UID:a", "FN:Person A", "TEL;TYPE=CELL:+99 100 20001"]),
        card(&["UID:b", "FN:Person B", "TEL;TYPE=CELL:+99 100 20002"]),
    ]);
    let world = machine.world.clone();
    let before = world.get().cards.clone();
    let (router, copies, _served) = running_on(machine);
    let state = router.runtime_state();
    let name = || async {
        let contacts = state.contacts_for_names().await.expect("contacts");
        contacts.name_of_number("+99 100 20001")
    };
    assert_eq!(name().await.as_deref(), Some("Person A"));

    // The private copy cannot be written: nothing is taken over and nothing changed.
    std::fs::create_dir_all(copies.parent().unwrap()).unwrap();
    std::fs::write(&copies, "in the way").unwrap();
    state.take_address_book_over().await.unwrap_err();
    assert_eq!(
        state.address_book_state().unwrap(),
        ContactBookState::TakeOverFailed
    );
    assert!(state.person_contacts().unwrap().people().is_empty());
    assert_eq!(name().await.as_deref(), Some("Person A"));

    // At the start of the machine it happens by itself.
    std::fs::remove_file(&copies).unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let exchange = tokio::spawn(state.clone().run_address_book_exchange(stopped));
    let until = |wanted: fn(&ContactBookState) -> bool| {
        let state = state.clone();
        async move {
            tokio::time::timeout(Duration::from_secs(20), async {
                while !wanted(&state.address_book_state().unwrap()) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the address book's state")
        }
    };
    until(|book| matches!(book, ContactBookState::TakenOver { .. })).await;
    assert_eq!(name().await.as_deref(), Some("Person A"));
    assert_eq!(state.person_contacts().unwrap().people().len(), 2);
    assert!(world.get().cards == before, "the address book changed");

    // Put back, it stays so, and the names stay.
    state.put_address_book_back().await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        state.address_book_state().unwrap(),
        ContactBookState::PutBack
    );
    assert_eq!(name().await.as_deref(), Some("Person A"));
    assert!(world.get().cards == before, "the address book changed");

    // The person's own wish takes it over again, and nobody is there twice.
    state.take_address_book_over().await.unwrap();
    until(|book| matches!(book, ContactBookState::TakenOver { .. })).await;
    assert_eq!(state.person_contacts().unwrap().people().len(), 2);
    stop.send_replace(true);
    exchange.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_an_address_book_says_so_and_names_from_its_contacts() {
    let (router, _, _served) = running_on(machine_with(Eds::Missing, |_| {}).await);
    let state = router.runtime_state();
    state.take_address_book_over().await.unwrap_err();
    assert_eq!(
        state.address_book_state().unwrap(),
        crate::local::ContactBookState::NoAddressBook
    );
    let contacts = state.contacts_for_names().await.expect("contacts");
    assert_eq!(contacts.name_of_number("+99 100 20001"), None);
}
