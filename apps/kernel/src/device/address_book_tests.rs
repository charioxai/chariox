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
    use crate::app::DaemonAppUpperExt as _;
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
