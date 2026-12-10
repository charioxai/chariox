//! Device events: what the machine's own services say changed (battery, SIM, mobile network,
//! connectivity, Bluetooth devices), as the phone shell's indicators learn it. The watcher asks
//! nothing on a timer: it reads a service once when it starts and again when one of the service's
//! change signals names something it follows. A change counts once it has held for a while, so a
//! connection that drops for a second or a headset that reconnects at once says nothing.
use super::{
    bluetooth, bus_name, error_name, log_debug, mobile, network, power, Bus, DeviceCondition,
    DeviceEvent, DeviceServices, DeviceSignal,
};
use futures_util::stream::{select_all, BoxStream, SelectAll};
use futures_util::{FutureExt as _, StreamExt as _};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;
use zbus::fdo::DBusProxy;
use zbus::message::Type;
use zbus::zvariant::Value;
use zbus::{Connection, MatchRule, Message, MessageStream};

/// Signals one match may hold while a reading is under way; the bus keeps what is past it.
const SIGNALS_QUEUED: usize = 64;
const BLUETOOTH_NAME_MAX_CHARS: usize = 64;

/// What tells that the facts of one service may have changed.
pub(super) struct Watched {
    /// The service's bus name and the name a person knows.
    pub(super) service: (&'static str, &'static str),
    pub(super) objects: Place,
    /// Each interface with the properties whose change is a reason to read again.
    pub(super) properties: &'static [(&'static str, &'static [&'static str])],
    /// The path of the service's object manager, when objects that carry facts come and go.
    pub(super) object_manager: Option<&'static str>,
}

/// Where the followed objects of a service are.
pub(super) enum Place {
    At(&'static str),
    Under(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Area {
    Power,
    Modem,
    Network,
    Bluetooth,
}

impl Area {
    const ALL: [Self; 4] = [Self::Power, Self::Modem, Self::Network, Self::Bluetooth];

    fn watched(self) -> &'static Watched {
        match self {
            Self::Power => &power::WATCHED,
            Self::Modem => &mobile::WATCHED,
            Self::Network => &network::WATCHED,
            Self::Bluetooth => &bluetooth::WATCHED,
        }
    }
}

/// One thing that is or is not so on this device.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Fact {
    BatteryLow,
    BatteryFull,
    SimMissing,
    SimPinRequired,
    SimReady,
    /// The modem is on a mobile network, its own carrier's or another's.
    MobileNetwork,
    Online,
    /// The Bluetooth device with this address is connected.
    Bluetooth(String),
}

impl Fact {
    fn area(&self) -> Area {
        match self {
            Self::BatteryLow | Self::BatteryFull => Area::Power,
            Self::SimMissing | Self::SimPinRequired | Self::SimReady | Self::MobileNetwork => {
                Area::Modem
            }
            Self::Online => Area::Network,
            Self::Bluetooth(_) => Area::Bluetooth,
        }
    }
}

/// What counts for a fact, and since when the service says otherwise.
#[derive(Debug)]
struct Settling {
    settled: bool,
    differs_since: Option<Instant>,
}

/// The device as the watcher knows it. A fact changes only after the services said the new
/// value for the whole hold; a reading that says the settled value again ends the wait.
#[derive(Debug, Default)]
struct Facts {
    facts: BTreeMap<Fact, Settling>,
    /// The services read at least once. A service's first reading is what is so, not news.
    read: BTreeSet<Area>,
    battery_percent: u8,
    /// The name each Bluetooth device last told, by address.
    bluetooth_names: BTreeMap<String, String>,
}

impl Facts {
    /// Takes one full reading of `area`: a fact of the area the reading does not name is not so.
    /// Returns the conditions a first reading finds.
    fn observe(
        &mut self,
        area: Area,
        mut reading: Vec<(Fact, bool)>,
        now: Instant,
    ) -> Vec<DeviceSignal> {
        for known in self.facts.keys().filter(|fact| fact.area() == area) {
            if !reading.iter().any(|(fact, _)| fact == known) {
                reading.push((known.clone(), false));
            }
        }
        let first = self.read.insert(area);
        let mut signals = Vec::new();
        for (fact, holds) in reading {
            if first {
                signals.extend(condition(&fact, holds));
                self.facts.insert(
                    fact,
                    Settling {
                        settled: holds,
                        differs_since: None,
                    },
                );
                continue;
            }
            let settling = self.facts.entry(fact).or_insert(Settling {
                settled: false,
                differs_since: None,
            });
            if settling.settled == holds {
                settling.differs_since = None;
            } else if settling.differs_since.is_none() {
                settling.differs_since = Some(now);
            }
        }
        self.forget_gone_bluetooth_devices();
        signals
    }

    /// The service of `area` stopped: what it last said and did not hold is dropped, what is
    /// settled stays, and its next reading is compared with that.
    fn stopped(&mut self, area: Area) {
        for (_, settling) in self
            .facts
            .iter_mut()
            .filter(|(fact, _)| fact.area() == area)
        {
            settling.differs_since = None;
        }
        self.forget_gone_bluetooth_devices();
    }

    /// When the next change will have held for `hold`.
    fn next_due(&self, hold: Duration) -> Option<Instant> {
        self.facts
            .values()
            .filter_map(|settling| settling.differs_since)
            .min()
            .map(|since| since + hold)
    }

    /// Settles every change that has held for `hold`, and says what each one means.
    fn settle(&mut self, now: Instant, hold: Duration) -> Vec<DeviceSignal> {
        let mut signals = Vec::new();
        let due: Vec<Fact> = self
            .facts
            .iter()
            .filter(|(_, settling)| {
                settling
                    .differs_since
                    .is_some_and(|since| now.duration_since(since) >= hold)
            })
            .map(|(fact, _)| fact.clone())
            .collect();
        for fact in due {
            let Some(settling) = self.facts.get_mut(&fact) else {
                continue;
            };
            settling.settled = !settling.settled;
            settling.differs_since = None;
            let holds = settling.settled;
            signals.extend(self.event(&fact, holds).map(DeviceSignal::Event));
            signals.extend(condition(&fact, holds));
        }
        self.forget_gone_bluetooth_devices();
        signals
    }

    fn event(&self, fact: &Fact, holds: bool) -> Option<DeviceEvent> {
        let bluetooth_name = |address: &String| {
            self.bluetooth_names
                .get(address)
                .unwrap_or(address)
                .to_owned()
        };
        match (fact, holds) {
            (Fact::BatteryLow, true) => Some(DeviceEvent::BatteryLow {
                percent: self.battery_percent,
            }),
            (Fact::BatteryFull, true) => Some(DeviceEvent::BatteryFull),
            (Fact::SimMissing, true) => Some(DeviceEvent::SimMissing),
            (Fact::SimPinRequired, true) => Some(DeviceEvent::SimPinRequired),
            (Fact::SimReady, true) => Some(DeviceEvent::SimReady),
            (Fact::MobileNetwork, true) => Some(DeviceEvent::MobileNetworkRegained),
            (Fact::MobileNetwork, false) => Some(DeviceEvent::MobileNetworkLost),
            (Fact::Online, true) => Some(DeviceEvent::ConnectivityRegained),
            (Fact::Online, false) => Some(DeviceEvent::ConnectivityLost),
            (Fact::Bluetooth(address), true) => Some(DeviceEvent::BluetoothConnected {
                name: bluetooth_name(address),
            }),
            (Fact::Bluetooth(address), false) => Some(DeviceEvent::BluetoothDisconnected {
                name: bluetooth_name(address),
            }),
            // A battery that is no longer low or full, a SIM that is back, unlocked or busy:
            // the opposite events say what came instead.
            (
                Fact::BatteryLow
                | Fact::BatteryFull
                | Fact::SimMissing
                | Fact::SimPinRequired
                | Fact::SimReady,
                false,
            ) => None,
        }
    }

    /// A Bluetooth device that is settled as not connected is like one never seen.
    fn forget_gone_bluetooth_devices(&mut self) {
        self.facts.retain(|fact, settling| {
            !matches!(fact, Fact::Bluetooth(_))
                || settling.settled
                || settling.differs_since.is_some()
        });
        let facts = &self.facts;
        self.bluetooth_names
            .retain(|address, _| facts.contains_key(&Fact::Bluetooth(address.clone())));
    }
}

/// The condition the person is told about that `fact` stands for.
fn condition(fact: &Fact, holds: bool) -> Option<DeviceSignal> {
    let condition = match fact {
        Fact::BatteryLow => DeviceCondition::BatteryLow,
        Fact::SimPinRequired => DeviceCondition::SimPinRequired,
        _ => return None,
    };
    Some(DeviceSignal::Condition { condition, holds })
}

impl DeviceServices {
    /// Follows this machine's device services and sends what they say to `signals`, until the
    /// receiver is gone or the system bus is. Ends at once on a machine without a system bus;
    /// on one whose bus has none of the services it waits for one to start and reads nothing.
    pub(crate) async fn watch_events(&self, signals: mpsc::Sender<DeviceSignal>) {
        let waits = self.environment.waits;
        // Readings have a connection of their own: a service that takes long to answer one
        // must not stop the signals from being taken off the other.
        let (Ok(listening), Ok(reading)) = (
            self.connect(Bus::System, waits.call).await,
            self.connect(Bus::System, waits.call).await,
        ) else {
            log_debug(
                "no system bus: this machine has no device events",
                serde_json::json!({}),
            );
            return;
        };
        match Watcher::start(&listening, reading, waits.event_hold, signals).await {
            Ok(watcher) => watcher.run().await,
            Err(error) => log_debug(
                "the system bus refused to say what changes",
                serde_json::json!({"error": error_name(&error)}),
            ),
        }
    }
}

struct Watcher {
    reading: Connection,
    changes: SelectAll<BoxStream<'static, (Area, zbus::Result<Message>)>>,
    hold: Duration,
    signals: mpsc::Sender<DeviceSignal>,
    /// The services that run now. Only they are read: a call to a stopped one would start it.
    running: BTreeSet<Area>,
    /// The services whose facts may have changed since their last reading.
    changed: BTreeSet<Area>,
    present_told: bool,
    facts: Facts,
}

impl Watcher {
    async fn start(
        listening: &Connection,
        reading: Connection,
        hold: Duration,
        signals: mpsc::Sender<DeviceSignal>,
    ) -> zbus::Result<Self> {
        let signal = |sender: &'static str, interface: &'static str, member: &'static str| {
            MatchRule::builder()
                .msg_type(Type::Signal)
                .sender(sender)?
                .interface(interface)?
                .member(member)
        };
        let mut rules = Vec::new();
        for area in Area::ALL {
            let watched = area.watched();
            let (service, _) = watched.service;
            let owner = signal(
                "org.freedesktop.DBus",
                "org.freedesktop.DBus",
                "NameOwnerChanged",
            )?
            .arg(0, service)?;
            rules.push((area, owner.build()));
            for (interface, _) in watched.properties {
                let changed = signal(
                    service,
                    "org.freedesktop.DBus.Properties",
                    "PropertiesChanged",
                )?
                .arg(0, *interface)?;
                let changed = match watched.objects {
                    Place::At(path) => changed.path(path)?,
                    Place::Under(namespace) => changed.path_namespace(namespace)?,
                };
                rules.push((area, changed.build()));
            }
            if let Some(manager) = watched.object_manager {
                for member in ["InterfacesAdded", "InterfacesRemoved"] {
                    let objects = signal(service, "org.freedesktop.DBus.ObjectManager", member)?
                        .path(manager)?;
                    rules.push((area, objects.build()));
                }
            }
        }
        // The matches are added before the names are asked for, so no start is missed between.
        let mut streams = Vec::with_capacity(rules.len());
        for (area, rule) in rules {
            let stream =
                MessageStream::for_match_rule(rule, listening, Some(SIGNALS_QUEUED)).await?;
            streams.push(stream.map(move |message| (area, message)).boxed());
        }
        let bus = DBusProxy::new(listening).await?;
        let mut running = BTreeSet::new();
        for area in Area::ALL {
            if bus
                .name_has_owner(bus_name(area.watched().service.0))
                .await?
            {
                running.insert(area);
            }
        }
        Ok(Self {
            reading,
            changes: select_all(streams),
            hold,
            signals,
            changed: running.clone(),
            running,
            present_told: false,
            facts: Facts::default(),
        })
    }

    async fn run(mut self) {
        loop {
            let mut signals = Vec::new();
            if !self.present_told && !self.running.is_empty() {
                self.present_told = true;
                signals.push(DeviceSignal::Present);
            }
            for area in std::mem::take(&mut self.changed) {
                if !self.running.contains(&area) {
                    continue;
                }
                if let Some(reading) = self.read(area).await {
                    signals.extend(self.facts.observe(area, reading, Instant::now()));
                }
            }
            signals.extend(self.facts.settle(Instant::now(), self.hold));
            for signal in signals {
                if self.signals.send(signal).await.is_err() {
                    return;
                }
            }
            let due = self.facts.next_due(self.hold);
            tokio::select! {
                change = self.changes.next() => match change {
                    Some((area, Ok(message))) => self.take(area, &message),
                    Some((_, Err(_))) => {}
                    // The system bus is gone, and the device services with it.
                    None => return,
                },
                () = async {
                    match due {
                        Some(due) => tokio::time::sleep_until(due).await,
                        None => std::future::pending().await,
                    }
                } => {}
                () = self.signals.closed() => return,
            }
            // One burst of signals is one reading.
            while let Some(Some((area, message))) = self.changes.next().now_or_never() {
                if let Ok(message) = message {
                    self.take(area, &message);
                }
            }
        }
    }

    /// Notes what one signal of `area`'s service changes.
    fn take(&mut self, area: Area, message: &Message) {
        let header = message.header();
        let body = message.body();
        match header.member().map(|member| member.as_str()) {
            Some("NameOwnerChanged") => {
                let Ok((_, old_owner, new_owner)) = body.deserialize::<(&str, &str, &str)>() else {
                    return;
                };
                if new_owner.is_empty() {
                    self.running.remove(&area);
                    self.facts.stopped(area);
                } else {
                    let known = !self.running.insert(area);
                    // A service that started between the matches and the asking was found
                    // running, and its first reading is already due: the signal of that same
                    // start, queued meanwhile, asks for no second one.
                    if !(known && old_owner.is_empty()) {
                        self.changed.insert(area);
                    }
                }
            }
            Some("PropertiesChanged") => {
                type Changed<'m> = (&'m str, HashMap<&'m str, Value<'m>>, Vec<&'m str>);
                let Ok((interface, changed, invalidated)) = body.deserialize::<Changed<'_>>()
                else {
                    return;
                };
                let followed = area
                    .watched()
                    .properties
                    .iter()
                    .find(|(name, _)| *name == interface)
                    .is_some_and(|(_, properties)| {
                        properties.iter().any(|property| {
                            changed.contains_key(property) || invalidated.contains(property)
                        })
                    });
                if followed {
                    self.changed.insert(area);
                }
            }
            Some("InterfacesAdded" | "InterfacesRemoved") => {
                self.changed.insert(area);
            }
            _ => {}
        }
    }

    /// One reading of `area`'s service: every fact it has now. `None` when the service has
    /// nothing to say (a machine without a battery, a modem or an adapter) or does not answer.
    async fn read(&mut self, area: Area) -> Option<Vec<(Fact, bool)>> {
        match area {
            Area::Power => {
                let battery = power::battery(&self.reading).await?;
                self.facts.battery_percent = battery.percent;
                Some(vec![
                    (Fact::BatteryLow, battery.low),
                    (Fact::BatteryFull, battery.full),
                ])
            }
            Area::Modem => {
                let sim = mobile::Mobile::new(&self.reading).sim().await?;
                Some(vec![
                    (Fact::SimMissing, sim.missing),
                    (Fact::SimPinRequired, sim.pin_required),
                    (Fact::SimReady, sim.ready),
                    (Fact::MobileNetwork, sim.on_network),
                ])
            }
            Area::Network => {
                let online = network::online(&self.reading).await?;
                Some(vec![(Fact::Online, online)])
            }
            Area::Bluetooth => {
                let connected = bluetooth::connected(&self.reading).await?;
                let mut reading = Vec::with_capacity(connected.len());
                for (address, name) in connected {
                    // A device names itself: one line of it, cut to a name's length.
                    let name = name
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(BLUETOOTH_NAME_MAX_CHARS)
                        .collect();
                    self.facts.bluetooth_names.insert(address.clone(), name);
                    reading.push((Fact::Bluetooth(address), true));
                }
                Some(reading)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOLD: Duration = Duration::from_secs(5);

    fn events(signals: Vec<DeviceSignal>) -> Vec<DeviceEvent> {
        signals
            .into_iter()
            .filter_map(|signal| match signal {
                DeviceSignal::Event(event) => Some(event),
                _ => None,
            })
            .collect()
    }

    /// A device that has been online since its first reading at `start`.
    fn online(start: Instant) -> Facts {
        let mut facts = Facts::default();
        let found = facts.observe(Area::Network, vec![(Fact::Online, true)], start);
        assert_eq!(
            found,
            vec![],
            "being online is no condition the person is told"
        );
        facts
    }

    #[test]
    fn what_a_service_first_says_is_how_things_are_and_no_event() {
        let start = Instant::now();
        let mut facts = Facts::default();

        let found = facts.observe(
            Area::Power,
            vec![(Fact::BatteryLow, true), (Fact::BatteryFull, false)],
            start,
        );

        assert_eq!(
            found,
            vec![DeviceSignal::Condition {
                condition: DeviceCondition::BatteryLow,
                holds: true
            }]
        );
        assert_eq!(facts.next_due(HOLD), None);
        assert_eq!(facts.settle(start + HOLD * 2, HOLD), vec![]);
    }

    #[test]
    fn a_change_is_an_event_once_it_has_held() {
        let start = Instant::now();
        let mut facts = online(start);

        facts.observe(Area::Network, vec![(Fact::Online, false)], start);

        assert_eq!(facts.next_due(HOLD), Some(start + HOLD));
        assert_eq!(
            facts.settle(start + HOLD - Duration::from_millis(1), HOLD),
            vec![]
        );
        assert_eq!(
            events(facts.settle(start + HOLD, HOLD)),
            vec![DeviceEvent::ConnectivityLost]
        );
        assert_eq!(facts.next_due(HOLD), None);
    }

    #[test]
    fn a_change_that_goes_back_within_the_hold_is_no_event_and_a_repeat_does_not_restart_it() {
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let mut facts = online(start);

        facts.observe(Area::Network, vec![(Fact::Online, false)], start);
        facts.observe(Area::Network, vec![(Fact::Online, true)], start + second);
        assert_eq!(facts.next_due(HOLD), None);
        assert_eq!(facts.settle(start + HOLD * 2, HOLD), vec![]);

        // Said twice, the loss still counts from when it was first said.
        let lost = start + HOLD * 3;
        facts.observe(Area::Network, vec![(Fact::Online, false)], lost);
        facts.observe(Area::Network, vec![(Fact::Online, false)], lost + second);
        assert_eq!(facts.next_due(HOLD), Some(lost + HOLD));
    }

    #[test]
    fn a_service_that_stops_takes_its_unsettled_change_with_it() {
        let start = Instant::now();
        let mut facts = online(start);
        facts.observe(Area::Network, vec![(Fact::Online, false)], start);

        facts.stopped(Area::Network);

        assert_eq!(facts.next_due(HOLD), None);
        // Back and online as before: nothing happened.
        facts.observe(Area::Network, vec![(Fact::Online, true)], start + HOLD);
        assert_eq!(facts.settle(start + HOLD * 3, HOLD), vec![]);
    }

    #[test]
    fn a_bluetooth_device_first_seen_after_the_first_reading_connects_as_an_event() {
        let start = Instant::now();
        let headset = || Fact::Bluetooth("AC:80:0A:11:22:33".into());
        let mut facts = Facts::default();
        facts.observe(Area::Bluetooth, vec![], start);
        facts
            .bluetooth_names
            .insert("AC:80:0A:11:22:33".into(), "WH-1000XM4".into());

        facts.observe(Area::Bluetooth, vec![(headset(), true)], start);
        assert_eq!(
            events(facts.settle(start + HOLD, HOLD)),
            vec![DeviceEvent::BluetoothConnected {
                name: "WH-1000XM4".into()
            }]
        );

        // A reading that no longer names it says it is not connected.
        facts.observe(Area::Bluetooth, vec![], start + HOLD);
        assert_eq!(
            events(facts.settle(start + HOLD * 2, HOLD)),
            vec![DeviceEvent::BluetoothDisconnected {
                name: "WH-1000XM4".into()
            }]
        );
        assert!(facts.facts.is_empty() && facts.bluetooth_names.is_empty());
    }
}
