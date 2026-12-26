// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The phone's address book against an evolution-data-server stand-in served on a private session bus with
//! EDS's own bus names, object paths, interfaces and method signatures (EDS 3.56, from its
//! `org.gnome.evolution.dataserver.AddressBook.xml` and `AddressBookFactory.xml`): the source
//! registry with its object manager, the address book factory, and the address book the factory
//! hands out under another bus name, as EDS serves each one from a process of its own.
use super::test_bus::PrivateBus;
use super::*;
use crate::error::DaemonError;
use crate::test_support::TestTempDir;
use chariox_kernel_state::runtime::state::DaemonAppStateExt as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use zbus::zvariant::OwnedObjectPath;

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

/// A card asked for by its uid is not written as in the list: its uid comes first, and the parameters of a line come
/// in another order.
fn read_alone(card: &str) -> String {
    let (uid, others): (Vec<&str>, Vec<&str>) = card
        .split("\r\n")
        .partition(|line| line.starts_with("UID:"));
    let others = others.into_iter().map(|line| match line.split_once(':') {
        Some((head, value)) => {
            let mut parameters = head.split(';');
            let name = parameters.next().unwrap_or_default();
            let mut others: Vec<&str> = parameters.collect();
            others.reverse();
            others.insert(0, name);
            format!("{}:{value}", others.join(";"))
        }
        None => line.to_owned(),
    });
    let mut lines: Vec<String> = others.collect();
    lines.splice(1..1, uid.into_iter().map(str::to_owned));
    lines.join("\r\n")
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
        card.map(|(_, card)| read_alone(card))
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
    /// Stores cards as another app saved them; each names its own id.
    fn seed(&self, cards: &[String]) {
        let mut world = self.world.get();
        for card in cards {
            let id = uid_of(card).expect("a seeded card has its id").to_owned();
            world.cards.push((id, card.clone()));
        }
    }

    fn calls(&self) -> Vec<String> {
        self.world.get().calls.clone()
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
        assert!(same_phone_number(one, other), "{one} and {other}");
        assert!(same_phone_number(other, one), "{other} and {one}");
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
        assert!(!same_phone_number(one, other), "{one} and {other}");
        assert!(!same_phone_number(other, one), "{other} and {one}");
    }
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

#[tokio::test]
async fn the_exchange_adds_changes_and_removes_cards_and_leaves_one_that_moved_on() {
    use crate::durable_state::person_contacts::ContactChange;
    use crate::person_contacts::BookStep;

    let machine = phone().await;
    machine.seed(&[
        card(&[
            "UID:a",
            "FN:Person A",
            "TEL;TYPE=HOME;X-EVOLUTION-E164=100,\"+99\":+99 100",
        ]),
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
    let left_out = machine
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
    assert_eq!(left_out, 1, "the one that moved on is told");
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
    app.set_device_services(Arc::new(services));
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

    // The machine starts and leaves the address book alone until the person says otherwise.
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
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(state.person_contacts().unwrap().people().is_empty());
    assert!(
        !copies.exists(),
        "nothing is copied before the person's word"
    );
    state.take_address_book_over().await.unwrap();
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

/// A machine right after its start: the desktop session, and the phone's address book with it, comes when the
/// returned step is taken.
async fn before_the_session() -> (Machine, impl FnOnce()) {
    let mut machine = phone().await;
    let socket = machine
        ._bus
        .address
        .strip_prefix("unix:path=")
        .unwrap()
        .to_owned();
    let (folder, session) = socket.rsplit_once('/').unwrap();
    let later = format!("{folder}/later-{session}");
    let mut environment = machine._bus.environment(machine._temp.path());
    environment.session_bus = BusAddress::At(format!("unix:path={later}"));
    let programs = machine._temp.path().join("programs");
    std::fs::create_dir(&programs).unwrap();
    std::fs::write(
        programs.join("org.gnome.evolution.dataserver.AddressBook.service"),
        "",
    )
    .unwrap();
    environment.session_programs = vec![programs];
    machine.services = DeviceServices::new(environment);
    let begin = move || std::os::unix::fs::symlink(&socket, &later).unwrap();
    (machine, begin)
}

/// Why a call by name was refused: the code, and what the agent reads.
fn refused_call(error: DaemonError) -> (String, String) {
    let refused = crate::transport::kernel_protocol::map_kernel_error(&error);
    (refused.code, refused.message)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_by_name_waits_until_the_contacts_are_loaded() {
    let (machine, begin) = before_the_session().await;
    machine.seed(&[
        card(&["UID:a", "FN:Person A", "TEL;TYPE=CELL:+99 100 20001"]),
        card(&["UID:b", "FN:Person B", "TEL;TYPE=CELL:+99 100 20002"]),
    ]);
    let (router, _, _served) = running_on(machine);
    let state = router.runtime_state();

    // They do not come: it says so, and not that nobody is called that.
    let refused = refused_call(state.number_to_dial("Person A").await.unwrap_err());
    assert_eq!(refused.0, "call_contacts_not_loaded");
    assert!(
        refused.1.contains("contacts are not loaded yet")
            && refused.1.contains("Nothing was dialled"),
        "{}",
        refused.1
    );

    let calling = tokio::spawn({
        let state = state.clone();
        async move { state.number_to_dial("Person A").await }
    });
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!calling.is_finished(), "the call waits for the contacts");
    begin();
    assert_eq!(calling.await.unwrap().unwrap(), "+99 100 20001");
    // Loaded, a name nobody has is told at once.
    let asked = std::time::Instant::now();
    let refused = refused_call(state.number_to_dial("Person C").await.unwrap_err());
    assert_eq!(refused.0, "call_contact_not_found");
    assert!(asked.elapsed() < Duration::from_secs(5));
}

/// "Person A" in the contacts of this machine.
fn save_person_a(state: &crate::runtime::state::KernelRuntimeState) {
    state
        .change_person_contacts(|_| {
            Ok(vec![
                crate::durable_state::person_contacts::ContactChange::Create {
                    id: "here".into(),
                    details: crate::local::ContactDetails {
                        name: "Person A".into(),
                        phones: vec![crate::local::ContactPhone {
                            number: "+99 100 20001".into(),
                            label: None,
                        }],
                        ..Default::default()
                    }
                    .into(),
                },
            ])
        })
        .unwrap();
}

/// A server with a modem never gets a phone's address book: nothing is waited for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_the_program_of_an_address_book_calls_by_name_at_once() {
    let mut machine = phone().await;
    machine.services = DeviceServices::new(DeviceEnvironment::without_buses(machine._temp.path()));
    let (router, _, _served) = running_on(machine);
    let state = router.runtime_state();
    save_person_a(&state);
    let asked = std::time::Instant::now();
    assert_eq!(
        state.number_to_dial("Person").await.unwrap(),
        "+99 100 20001"
    );
    let refused = refused_call(state.number_to_dial("Person B").await.unwrap_err());
    assert_eq!(refused.0, "call_contact_not_found");
    assert!(asked.elapsed() < Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn before_the_contacts_are_loaded_only_a_whole_name_saved_here_is_dialled() {
    let (machine, _begin) = before_the_session().await;
    let (router, _, _served) = running_on(machine);
    let state = router.runtime_state();
    save_person_a(&state);
    let asked = std::time::Instant::now();
    assert_eq!(
        state.number_to_dial("person a").await.unwrap(),
        "+99 100 20001"
    );
    assert!(asked.elapsed() < Duration::from_secs(5));
    // Another "Person" may be in the address book: it says who is here, in words that then find exactly that one.
    let refused = refused_call(state.number_to_dial("Person").await.unwrap_err());
    assert_eq!(refused.0, "call_contacts_not_loaded");
    assert!(
        refused.1.contains("Person A (ending 0001)"),
        "{}",
        refused.1
    );
    assert_eq!(
        state
            .number_to_dial("Person A (ending 0001)")
            .await
            .unwrap(),
        "+99 100 20001"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_caller_gets_the_name_as_soon_as_the_contacts_are_loaded() {
    use crate::calls::watcher::ModemSignal;

    let (machine, begin) = before_the_session().await;
    machine.seed(&[card(&[
        "UID:a",
        "FN:Person A",
        "TEL;TYPE=CELL:+99 100 20001",
    ])]);
    let (router, _, _served) = running_on(machine);
    let state = router.runtime_state();
    let (modem, _) = state.calls().test_parts();
    state.reconcile_calls(ModemSignal::Modems).await;
    modem.simulate_incoming_call("0", "+9910020001").unwrap();
    state.reconcile_calls(ModemSignal::Calls).await;
    let owner = state.kernel_owner_user_id();
    let title = || {
        state
            .open_kernel_wide_inbox_interactions(&owner)
            .into_iter()
            .map(|(_, _, card)| card)
            .find(|card| card.card_type() == "incoming_call")
            .and_then(|card| card.title().map(str::to_owned))
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(title().as_deref(), Some("+9910020001"));
    assert_eq!(state.calls().open_calls()[0].contact_name, None);

    // Nothing about the call changes any more; only the contacts come.
    begin();
    tokio::time::timeout(Duration::from_secs(10), async {
        while title().as_deref() != Some("Person A") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the name on the ringing card");
    assert_eq!(
        state.calls().open_calls()[0].contact_name.as_deref(),
        Some("Person A")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_machine_without_an_address_book_says_so_and_names_from_its_contacts() {
    let (router, _, _served) = running_on(machine_with(Eds::Missing, |_| {}).await);
    let state = router.runtime_state();
    // It says so by itself, so no window offers what is not there.
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let exchange = tokio::spawn(state.clone().run_address_book_exchange(stopped));
    tokio::time::timeout(Duration::from_secs(20), async {
        while state.address_book_state().unwrap() != crate::local::ContactBookState::NoAddressBook {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the missing address book is told");
    stop.send_replace(true);
    exchange.await.unwrap();
    state.take_address_book_over().await.unwrap_err();
    let contacts = state.contacts_for_names().await.expect("contacts");
    assert_eq!(contacts.name_of_number("+99 100 20001"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_machine_lacks_is_told_and_nothing_is_opened() {
    for eds in [Eds::Missing, Eds::NoAddressBook] {
        let machine = machine_with(eds, |_| {}).await;
        let refused = machine.services.address_book_cards().await.err().unwrap();
        assert_eq!(code(refused).0, "contacts_absent");
        assert!(machine.calls().is_empty());
    }
    let temp = TestTempDir::new("device-contacts-no-bus");
    let services = DeviceServices::new(DeviceEnvironment::without_buses(temp.path()));
    let refused = services.address_book_cards().await.err().unwrap();
    assert_eq!(code(refused).0, "device_bus_unavailable");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_address_book_that_never_answers_ends_the_exchange() {
    let phone = machine_with(Eds::Phone, |waits| {
        waits.call = Duration::from_millis(300);
    })
    .await;
    phone.world.get().hangs = true;
    let refused = phone.services.address_book_cards().await.err().unwrap();
    assert_eq!(
        code(refused),
        refusal(
            "contacts_unavailable",
            "The phone's address book did not answer in time. Try again."
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_of_the_address_books_own_is_told_without_its_words() {
    let phone = phone().await;
    phone.world.get().refuses_changes = true;
    let log = crate::logging::capture::start();
    let add = crate::person_contacts::BookStep::Add {
        contact_id: "a".into(),
        card: card(&["FN:Ana García", "TEL:+34 612 345 678"]),
        photo: None,
    };
    let refused = phone.services.address_book_steps(vec![add], |_| Ok(()));

    // Its own words may quote a contact, so they are in no answer.
    assert_eq!(
        code(refused.await.unwrap_err()),
        refusal(
            "contacts_refused",
            "The phone's address book refused that. Try again."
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_the_address_book_is_heard_whoever_made_it() {
    let machine = phone().await;
    assert!(
        machine.calls().is_empty(),
        "nobody follows: EDS is not asked"
    );
    let mut watch = machine.services.follow(Followed::AddressBook);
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
    let ana = card(&["VERSION:3.0", "UID:pas-id-1", "FN:Ana García"]);
    for (signal, contact) in [
        ("ObjectsAdded", ana.as_str()),
        ("ObjectsModified", ana.as_str()),
        ("ObjectsRemoved", "pas-id-1"),
    ] {
        view_says(&machine, signal, &[contact]).await;
        assert!(heard(&mut watch).await, "{signal}");
        tokio::time::sleep(Duration::from_millis(900)).await;
    }
    // What the view reports while it loads is no change.
    machine._eds[2]
        .emit_signal(None::<&str>, VIEW_PATH, VIEW, "Complete", &("", ""))
        .await
        .unwrap();
    let nothing = tokio::time::timeout(Duration::from_secs(2), watch.changed()).await;
    assert!(nothing.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contacts_list_get_and_by_number_read_kernel_and_address_book_together_and_report_unreadable_book(
) {
    use crate::local::{LocalDaemonRequest, LocalDaemonResponse, PersonContactsCommand};
    use crate::runtime::command::KernelCommand;
    use serde_json::Value;

    async fn ask_contacts(
        router: &crate::runtime::router::CommandRouter,
        command: PersonContactsCommand,
    ) -> Result<Value, DaemonError> {
        let request =
            LocalDaemonRequest::PersonContacts(crate::local::PersonContactsRequest { command });
        let cmd = KernelCommand::from_local_request("contacts-book-test", None, None, &request);
        match router.dispatch(cmd, request).await? {
            LocalDaemonResponse::PersonContacts { contacts } => {
                Ok(serde_json::to_value(contacts).unwrap())
            }
            other => panic!("expected PersonContacts response, got {other:?}"),
        }
    }

    let machine = machine_with(Eds::Phone, |waits| {
        waits.call = Duration::from_millis(250);
    })
    .await;
    // 1. Contact only in address book (Bruno Alvarez),
    // 3. Contact in both (Aino Laine),
    // 4. Similar name in address book (Riikka Korhonen).
    machine.seed(&[
        card(&[
            "UID:book-bruno",
            "FN:Bruno Alvarez",
            "TEL;TYPE=CELL:+99 100 20101",
            "EMAIL:bruno@example.test",
        ]),
        card(&[
            "UID:book-aino",
            "FN:Aino Laine",
            "TEL;TYPE=CELL:+99 100 20103",
            "EMAIL:aino@example.test",
        ]),
        card(&[
            "UID:book-riikka",
            "FN:Riikka Korhonen",
            "TEL;TYPE=CELL:+99 100 20104",
        ]),
    ]);
    let world = machine.world.clone();
    let (router, _, _served) = running_on(machine);

    // 2. Contact only in kernel (Kalle Virtanen),
    // 3. Same contact in kernel (Aino Laine),
    // 4. Similar name in kernel (Riia Korhonen).
    // Seeded directly in Chariox's own store (pre-existing contacts from another machine).
    let mut seed_changes = Vec::new();
    for (idx, (name, number, email)) in [
        (
            "Kalle Virtanen",
            "+99 100 20102",
            Some("kalle@example.test"),
        ),
        ("Aino Laine", "+99 100 20103", None),
        ("Riika Korhonen", "+99 100 20105", None),
    ]
    .into_iter()
    .enumerate()
    {
        let details = crate::local::ContactDetails {
            name: name.into(),
            phones: vec![crate::local::ContactPhone {
                number: number.into(),
                label: None,
            }],
            emails: email
                .map(|address| crate::local::ContactEmail {
                    address: address.into(),
                    label: None,
                })
                .into_iter()
                .collect(),
            ..Default::default()
        };
        seed_changes.push(
            crate::durable_state::person_contacts::ContactChange::Create {
                id: format!("stored-{idx}"),
                details: details.into(),
            },
        );
    }
    router
        .runtime_state()
        .change_person_contacts(|_| Ok(seed_changes))
        .unwrap();

    // Contact only in address book: found by list(query), list(email), get(id), by_number; number and email present.
    let bruno_list = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("Bruno".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        bruno_list["total"], 1,
        "Bruno only in address book: {bruno_list}"
    );
    assert_eq!(
        bruno_list["contacts"][0]["details"]["name"],
        "Bruno Alvarez"
    );
    assert_eq!(
        bruno_list["contacts"][0]["details"]["phones"][0]["number"],
        "+99 100 20101"
    );
    assert_eq!(
        bruno_list["contacts"][0]["details"]["emails"][0]["address"],
        "bruno@example.test"
    );
    let bruno_by_email = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("bruno@example.test".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(bruno_by_email["total"], 1);
    let bruno_id = bruno_list["contacts"][0]["id"].as_str().unwrap().to_owned();
    let bruno_get = ask_contacts(&router, PersonContactsCommand::Get { id: bruno_id })
        .await
        .unwrap();
    assert_eq!(bruno_get["contact"]["details"]["name"], "Bruno Alvarez");
    assert_eq!(
        bruno_get["contact"]["details"]["phones"][0]["number"],
        "+99 100 20101"
    );
    assert_eq!(
        bruno_get["contact"]["details"]["emails"][0]["address"],
        "bruno@example.test"
    );
    let bruno_num = ask_contacts(
        &router,
        PersonContactsCommand::ByNumber {
            number: "+99 100 20101".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(bruno_num["total"], 1);
    assert_eq!(bruno_num["contacts"][0]["details"]["name"], "Bruno Alvarez");

    // Contact only in kernel: found with both number and email.
    let kalle_list = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("Kalle".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(kalle_list["total"], 1);
    assert_eq!(
        kalle_list["contacts"][0]["details"]["name"],
        "Kalle Virtanen"
    );
    assert_eq!(
        kalle_list["contacts"][0]["details"]["phones"][0]["number"],
        "+99 100 20102"
    );
    assert_eq!(
        kalle_list["contacts"][0]["details"]["emails"][0]["address"],
        "kalle@example.test"
    );
    let kalle_by_email = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("kalle@example.test".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(kalle_by_email["total"], 1);

    // Contact in both: deduplicated to one person, merges phone + email, keeps kernel id (so update still works).
    let aino_list = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("Aino".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        aino_list["total"], 1,
        "Aino in both must appear once: {aino_list}"
    );
    assert_eq!(
        aino_list["contacts"][0]["details"]["phones"][0]["number"],
        "+99 100 20103"
    );
    assert_eq!(
        aino_list["contacts"][0]["details"]["emails"][0]["address"],
        "aino@example.test"
    );
    let aino_by_email = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("aino@example.test".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(aino_by_email["total"], 1);
    let aino_id = aino_list["contacts"][0]["id"].as_str().unwrap().to_owned();
    assert!(
        !aino_id.starts_with("card-"),
        "joined contact should keep stored kernel id, got {aino_id}"
    );
    let mut updated_aino: crate::local::ContactDetails =
        serde_json::from_value(aino_list["contacts"][0]["details"].clone()).unwrap();
    updated_aino.note = Some("table confirmed".into());
    ask_contacts(
        &router,
        PersonContactsCommand::Update {
            id: aino_id,
            was: None,
            now: updated_aino,
        },
    )
    .await
    .unwrap();

    // Full list shows all 5 distinct contacts across kernel + address book.
    let all = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: None,
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    let all_names: Vec<&str> = all["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["details"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        all_names,
        vec![
            "Aino Laine",
            "Bruno Alvarez",
            "Kalle Virtanen",
            "Riika Korhonen",
            "Riikka Korhonen",
        ]
    );

    // Two with similar names across address book + kernel: sound/spelling query returns both.
    let similar = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("Korhonen".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    let similar_names: Vec<&str> = similar["contacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["details"]["name"].as_str().unwrap())
        .collect();
    assert!(
        similar_names.contains(&"Riikka Korhonen") && similar_names.contains(&"Riika Korhonen"),
        "similar names across both stores must both surface, got {similar_names:?}"
    );

    // Address book not answering: never report missing contact or full list as 0!
    world.get().hangs = true;
    let bruno_err = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("Bruno".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(bruno_err).0, "contacts_book_unreadable");

    let all_err = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: None,
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(all_err).0, "contacts_book_unreadable");

    let get_err = ask_contacts(
        &router,
        PersonContactsCommand::Get {
            id: "card-book-bruno".into(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(get_err).0, "contacts_book_unreadable");

    let num_err = ask_contacts(
        &router,
        PersonContactsCommand::ByNumber {
            number: "+99 100 20101".into(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(num_err).0, "contacts_book_unreadable");

    // Kernel-only contact is still found even while address book is hung.
    let kalle_still = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("Kalle".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(kalle_still["total"], 1);
    assert_eq!(
        kalle_still["contacts"][0]["details"]["name"],
        "Kalle Virtanen"
    );

    // BookStatus (used by the Contacts resource watch owner check) still succeeds.
    assert!(ask_contacts(&router, PersonContactsCommand::BookStatus)
        .await
        .is_ok());

    // After takeover: list reads Chariox's own store ONLY and does not touch the address book.
    world.get().hangs = false;
    router
        .runtime_state()
        .take_address_book_over()
        .await
        .unwrap();
    world.get().calls.clear();
    let taken_bruno = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("Bruno".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(taken_bruno["total"], 1);
    assert_eq!(
        taken_bruno["contacts"][0]["details"]["phones"][0]["number"],
        "+99 100 20101"
    );
    assert_eq!(
        taken_bruno["contacts"][0]["details"]["emails"][0]["address"],
        "bruno@example.test"
    );
    assert!(
        world.get().calls.is_empty(),
        "taken-over list must not read the address book, saw {:?}",
        world.get().calls
    );

    // After put_book_back: list reads the phone's address book again and finds a newly added card once with number and email.
    router
        .runtime_state()
        .put_address_book_back()
        .await
        .unwrap();
    world.get().cards.push((
        "book-tomas".into(),
        card(&[
            "UID:book-tomas",
            "FN:Tomas Lind",
            "TEL;TYPE=CELL:+99 100 20106",
            "EMAIL:tomas@example.test",
        ]),
    ));
    let tomas_list = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("Tomas".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        tomas_list["total"], 1,
        "after put_book_back, new address-book card must be found once: {tomas_list}"
    );
    assert_eq!(tomas_list["contacts"][0]["details"]["name"], "Tomas Lind");
    assert_eq!(
        tomas_list["contacts"][0]["details"]["phones"][0]["number"],
        "+99 100 20106"
    );
    assert_eq!(
        tomas_list["contacts"][0]["details"]["emails"][0]["address"],
        "tomas@example.test"
    );
    // Shared names_now() lookup (used by list, call, text, and mail) finds email and number across both stores.
    let names = router.runtime_state().names_now().await.expect("names_now");
    assert_eq!(names.contacts.with_email("tomas@example.test").len(), 1);
    assert_eq!(names.contacts.with_number("+99 100 20106").len(), 1);
    assert_eq!(names.contacts.with_email("aino@example.test").len(), 1);
    assert_eq!(names.contacts.with_number("+99 100 20103").len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phone_writes_go_to_address_book_only_until_takeover_and_never_sync_to_peers() {
    use crate::local::{
        ContactDetails, ContactEmail, ContactPhone, LocalDaemonRequest, LocalDaemonResponse,
        PersonContactsCommand,
    };
    use crate::runtime::command::KernelCommand;
    use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
    use serde_json::Value;

    async fn ask_contacts(
        router: &crate::runtime::router::CommandRouter,
        command: PersonContactsCommand,
    ) -> Result<Value, DaemonError> {
        let request =
            LocalDaemonRequest::PersonContacts(crate::local::PersonContactsRequest { command });
        let cmd = KernelCommand::from_local_request("contacts-write-test", None, None, &request);
        match router.dispatch(cmd, request).await? {
            LocalDaemonResponse::PersonContacts { contacts } => {
                Ok(serde_json::to_value(contacts).unwrap())
            }
            other => panic!("expected PersonContacts response, got {other:?}"),
        }
    }

    let machine = machine_with(Eds::Phone, |waits| {
        waits.call = Duration::from_millis(250);
    })
    .await;
    // Existing card on the phone with a real PNG photo, group (CATEGORIES), and birthday (BDAY).
    let tiny_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    machine.seed(&[card(&[
        "UID:book-elena",
        "FN:Elena Novak",
        "TEL;TYPE=CELL:+99 100 30101",
        "EMAIL:elena@example.test",
        "CATEGORIES:Friends",
        "BDAY:1990-01-02",
        &format!("PHOTO;ENCODING=b;TYPE=PNG:{tiny_png_b64}"),
    ])]);
    let world = machine.world.clone();
    let (router, _, _served) = running_on(machine);
    let state = router.runtime_state();

    // 1. Create on phone while not taken over: lands in EDS only, nothing in Chariox SQLite.
    let created = ask_contacts(
        &router,
        PersonContactsCommand::Create {
            contact: ContactDetails {
                name: "Sami Koskinen".into(),
                phones: vec![ContactPhone {
                    number: "+99 100 30102".into(),
                    label: None,
                }],
                emails: vec![ContactEmail {
                    address: "sami@example.test".into(),
                    label: None,
                }],
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    let sami_id = created["contact"]["id"].as_str().unwrap().to_owned();
    assert!(
        sami_id.starts_with("card-"),
        "new contact on phone must live in EDS, got {sami_id}"
    );
    assert!(
        state.person_contacts().unwrap().people().is_empty(),
        "Chariox SQLite must remain empty while not taken over"
    );
    assert_eq!(
        state
            .durable_state_store()
            .person_contacts_here()
            .unwrap()
            .sequence,
        0
    );
    // Found by list, call/text/mail shared reader (number AND email).
    let names = state.names_now().await.expect("names_now");
    assert_eq!(names.contacts.with_number("+99 100 30102").len(), 1);
    assert_eq!(names.contacts.with_email("sami@example.test").len(), 1);

    // 2. Edit + Star (favourite) on an existing phone card: keeps photo, CATEGORIES, BDAY; zero SQLite writes.
    let updated_elena = ask_contacts(
        &router,
        PersonContactsCommand::Update {
            id: "card-book-elena".into(),
            was: None,
            now: ContactDetails {
                name: "Elena Novak".into(),
                phones: vec![ContactPhone {
                    number: "+99 100 30199".into(),
                    label: None,
                }],
                emails: vec![ContactEmail {
                    address: "elena.new@example.test".into(),
                    label: None,
                }],
                favorite: true,
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(updated_elena["contact"]["details"]["favorite"], true);
    assert_eq!(
        updated_elena["contact"]["details"]["phones"][0]["number"],
        "+99 100 30199"
    );
    assert_eq!(
        updated_elena["contact"]["details"]["emails"][0]["address"],
        "elena.new@example.test"
    );
    let elena_card = world
        .get()
        .cards
        .iter()
        .find(|(uid, _)| uid == "book-elena")
        .map(|(_, text)| text.clone())
        .expect("elena card still in EDS");
    let elena_parsed = crate::person_contacts::vcard::Card::parse(&elena_card);
    assert!(
        elena_parsed.photo_bytes().is_some(),
        "photo must be kept on edit: {elena_card}"
    );
    assert!(
        elena_card.contains("CATEGORIES:Friends"),
        "group must be kept on edit: {elena_card}"
    );
    assert!(
        elena_card.contains("BDAY:1990-01-02"),
        "unknown fields must be kept on edit: {elena_card}"
    );
    assert!(
        elena_card.contains("X-FOLKS-FAVOURITE:true"),
        "star must be written on EDS card: {elena_card}"
    );
    assert!(state.person_contacts().unwrap().people().is_empty());

    // 2b. Update with `was` preserves concurrent EDS edits made while the editor was open.
    let elena_was: ContactDetails =
        serde_json::from_value(updated_elena["contact"]["details"].clone()).unwrap();
    {
        let mut guard = world.get();
        let (_, stored) = guard
            .cards
            .iter_mut()
            .find(|(uid, _)| uid == "book-elena")
            .unwrap();
        *stored = stored.replace(
            "END:VCARD",
            "TEL;TYPE=WORK,VOICE:+99 100 30888\r\nEND:VCARD",
        );
    }
    let mut elena_now = elena_was.clone();
    elena_now.note = Some("concurrent safe".into());
    let merged_elena = ask_contacts(
        &router,
        PersonContactsCommand::Update {
            id: "card-book-elena".into(),
            was: Some(elena_was),
            now: elena_now,
        },
    )
    .await
    .unwrap();
    let elena_phones: Vec<&str> = merged_elena["contact"]["details"]["phones"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["number"].as_str().unwrap())
        .collect();
    assert!(
        elena_phones.contains(&"+99 100 30199") && elena_phones.contains(&"+99 100 30888"),
        "concurrent EDS phone must be kept when `was` is passed: {elena_phones:?}"
    );
    assert_eq!(
        merged_elena["contact"]["details"]["note"],
        "concurrent safe"
    );

    // 3. Delete phone card: removed from EDS, zero SQLite writes.
    ask_contacts(
        &router,
        PersonContactsCommand::Delete {
            id: sami_id.clone(),
        },
    )
    .await
    .unwrap();
    let after_del = ask_contacts(
        &router,
        PersonContactsCommand::List {
            query: Some("Sami".into()),
            limit: None,
            offset: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(after_del["total"], 0);
    assert!(state.person_contacts().unwrap().people().is_empty());

    // 4. Import vCard (with photo) + UndoImport: writes to EDS only, zero SQLite writes.
    let vcf = format!(
        "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Noora Mäkinen\r\nTEL;TYPE=CELL:+99 100 30103\r\nEMAIL:noora@example.test\r\nPHOTO;ENCODING=b;TYPE=PNG:{tiny_png_b64}\r\nEND:VCARD\r\n"
    );
    let preview = ask_contacts(
        &router,
        PersonContactsCommand::PreviewImport {
            vcard_text: Some(vcf.clone()),
            path: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(preview["new_count"], 1);
    let imported = ask_contacts(
        &router,
        PersonContactsCommand::ImportVcard {
            vcard_text: Some(vcf.clone()),
            path: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(imported["created"], 1);
    let batch_id = imported["batch_id"].as_str().unwrap().to_owned();
    assert!(state.person_contacts().unwrap().people().is_empty());
    let noora_card = world
        .get()
        .cards
        .iter()
        .find(|(_, text)| text.contains("Noora"))
        .map(|(_, text)| text.clone())
        .expect("imported card in EDS");
    assert!(
        crate::person_contacts::vcard::Card::parse(&noora_card)
            .photo_bytes()
            .is_some(),
        "imported photo must be on EDS card: {noora_card}"
    );
    // Re-importing the exact same vCard with photo is idempotent (unchanged, not merged).
    let re_preview = ask_contacts(
        &router,
        PersonContactsCommand::PreviewImport {
            vcard_text: Some(vcf.clone()),
            path: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(re_preview["unchanged_count"], 1);
    assert_eq!(re_preview["merge_count"], 0);
    let re_imported = ask_contacts(
        &router,
        PersonContactsCommand::ImportVcard {
            vcard_text: Some(vcf),
            path: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(re_imported["unchanged"], 1);
    assert_eq!(re_imported["merged"], 0);
    // Importing a matching card with a different photo must NOT overwrite Elena's existing EDS photo.
    let elena_photo_before = crate::person_contacts::vcard::Card::parse(
        &world
            .get()
            .cards
            .iter()
            .find(|(uid, _)| uid == "book-elena")
            .unwrap()
            .1,
    )
    .photo_bytes()
    .expect("elena photo before");
    let other_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAQAAADZc7J/AAAAEElEQVR42mP8/5+BGYwYAAABwQAB92v5tQAAAABJRU5ErkJggg==";
    let elena_vcf = format!(
        "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Elena Novak\r\nTEL;TYPE=CELL:+99 100 30199\r\nEMAIL:elena.extra@example.test\r\nPHOTO;ENCODING=b;TYPE=PNG:{other_png_b64}\r\nEND:VCARD\r\n"
    );
    let elena_import = ask_contacts(
        &router,
        PersonContactsCommand::ImportVcard {
            vcard_text: Some(elena_vcf),
            path: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(elena_import["merged"], 1);
    let elena_photo_after = crate::person_contacts::vcard::Card::parse(
        &world
            .get()
            .cards
            .iter()
            .find(|(uid, _)| uid == "book-elena")
            .unwrap()
            .1,
    )
    .photo_bytes()
    .expect("elena photo after");
    assert_eq!(
        elena_photo_after, elena_photo_before,
        "import must never overwrite an existing EDS photo"
    );
    let undone = ask_contacts(&router, PersonContactsCommand::UndoImport { batch_id })
        .await
        .unwrap();
    assert_eq!(undone["removed"], 1);
    assert!(world
        .get()
        .cards
        .iter()
        .all(|(_, text)| !text.contains("Noora")));

    // 5. Peer machine asking for contact changes sees NOTHING from any phone-address-book write.
    let RelayPeerResponse::ContactChanges {
        contacts: peer_records,
        ..
    } = state
        .serve_contacts_peer(
            "peer-laptop",
            RelayPeerRequest::ReadContactChanges { after: None },
        )
        .await
        .unwrap()
    else {
        panic!("expected ContactChanges");
    };
    assert!(
        peer_records.0.is_empty(),
        "no phone-book contact may ever sync to another machine, got {}",
        peer_records.0.len()
    );

    // 6. Unreachable address book on write: clear refusal, NEVER silently saves to Chariox SQLite.
    world.get().hangs = true;
    let create_err = ask_contacts(
        &router,
        PersonContactsCommand::Create {
            contact: ContactDetails {
                name: "Lost Never".into(),
                phones: vec![ContactPhone {
                    number: "+99 100 30109".into(),
                    label: None,
                }],
                ..Default::default()
            },
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(create_err).0, "contacts_book_unreadable");
    assert!(
        state.person_contacts().unwrap().people().is_empty(),
        "unreachable address book must never silently write to Chariox SQLite"
    );
    world.get().hangs = false;

    // 7. Pre-existing Chariox contact stays readable and editing it stays in Chariox only (not duplicated to EDS).
    state
        .change_person_contacts(|_| {
            Ok(vec![
                crate::durable_state::person_contacts::ContactChange::Create {
                    id: "cloud-only-1".into(),
                    details: ContactDetails {
                        name: "Mikko Stored".into(),
                        phones: vec![ContactPhone {
                            number: "+99 100 30110".into(),
                            label: None,
                        }],
                        ..Default::default()
                    }
                    .into(),
                },
            ])
        })
        .unwrap();
    let eds_count_before = world.get().cards.len();
    ask_contacts(
        &router,
        PersonContactsCommand::Update {
            id: "cloud-only-1".into(),
            was: None,
            now: ContactDetails {
                name: "Mikko Stored".into(),
                phones: vec![ContactPhone {
                    number: "+99 100 30111".into(),
                    label: None,
                }],
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert_eq!(world.get().cards.len(), eds_count_before);

    // 8. After takeover: Create writes to Chariox SQLite as today, and stale `card-<uid>` Update/Delete
    // are refused with `contacts_not_found` without touching EDS.
    state.take_address_book_over().await.unwrap();
    world.get().calls.clear();
    let stale_update_err = ask_contacts(
        &router,
        PersonContactsCommand::Update {
            id: "card-book-elena".into(),
            was: None,
            now: ContactDetails {
                name: "Elena Stale".into(),
                ..Default::default()
            },
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(stale_update_err).0, "contacts_not_found");
    let stale_delete_err = ask_contacts(
        &router,
        PersonContactsCommand::Delete {
            id: "card-book-elena".into(),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(code(stale_delete_err).0, "contacts_not_found");
    assert!(
        world.get().calls.is_empty(),
        "post-takeover stale card-<uid> writes must not touch EDS, saw {:?}",
        world.get().calls
    );
    let after_takeover = ask_contacts(
        &router,
        PersonContactsCommand::Create {
            contact: ContactDetails {
                name: "Olli Taken".into(),
                phones: vec![ContactPhone {
                    number: "+99 100 30112".into(),
                    label: None,
                }],
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!after_takeover["contact"]["id"]
        .as_str()
        .unwrap()
        .starts_with("card-"));

    // 9. After put_book_back: Create writes directly to EDS again, not Chariox SQLite.
    state.put_address_book_back().await.unwrap();
    let seq_before_back_create = state
        .durable_state_store()
        .person_contacts_here()
        .unwrap()
        .sequence;
    let after_back = ask_contacts(
        &router,
        PersonContactsCommand::Create {
            contact: ContactDetails {
                name: "Katri Back".into(),
                phones: vec![ContactPhone {
                    number: "+99 100 30113".into(),
                    label: None,
                }],
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(after_back["contact"]["id"]
        .as_str()
        .unwrap()
        .starts_with("card-"));
    assert_eq!(
        state
            .durable_state_store()
            .person_contacts_here()
            .unwrap()
            .sequence,
        seq_before_back_create
    );

    // 10. Non-phone machine without EDS: Create writes to Chariox SQLite as today.
    let (desktop_router, _, _desktop_served) = running_on(machine_with(Eds::Missing, |_| {}).await);
    let desktop_created = ask_contacts(
        &desktop_router,
        PersonContactsCommand::Create {
            contact: ContactDetails {
                name: "Desk Person".into(),
                phones: vec![ContactPhone {
                    number: "+99 100 30114".into(),
                    label: None,
                }],
                ..Default::default()
            },
        },
    )
    .await
    .unwrap();
    assert!(!desktop_created["contact"]["id"]
        .as_str()
        .unwrap()
        .starts_with("card-"));
}
