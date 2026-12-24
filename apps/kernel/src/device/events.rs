//! Device events: what the machine's own services say changed (battery, SIM, mobile network,
//! connectivity, Bluetooth devices), as the phone shell's indicators learn it. The watcher asks
//! nothing on a timer: it reads a service once when it starts and again when one of the service's
//! change signals names something it follows. A change counts once it has held for a while, so a
//! connection that drops for a second or a headset that reconnects at once says nothing.
use super::battery_saving::{Charge, ASK_AT, CHARGED_UNSEEN_AT, ENOUGH_AT};
use super::signals::{self, Signals, Told, Watched};
use super::{
    bluetooth, bus_name, error_name, log_debug, log_info, log_warn, mobile, network, power, Bus,
    DeviceCondition, DeviceEvent, DeviceServices, DeviceSignal,
};
use futures_util::stream::{select_all, SelectAll};
use futures_util::{FutureExt as _, StreamExt as _};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;
use zbus::fdo::DBusProxy;
use zbus::{Connection, Message};

const BLUETOOTH_NAME_MAX_CHARS: usize = 64;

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
    /// What battery saving goes by, see `Charge`.
    BatteryShort,
    BatteryPlugged,
    BatteryRecharged,
    BatteryEnough,
    BatteryBelowEnough,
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
            Self::BatteryLow
            | Self::BatteryFull
            | Self::BatteryShort
            | Self::BatteryPlugged
            | Self::BatteryRecharged
            | Self::BatteryEnough
            | Self::BatteryBelowEnough => Area::Power,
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
            // Battery saving's own rules are no news. A battery that is no longer low or full, a SIM that is back, unlocked or busy:
            // the opposite events say what came instead.
            (
                Fact::BatteryShort
                | Fact::BatteryPlugged
                | Fact::BatteryRecharged
                | Fact::BatteryEnough
                | Fact::BatteryBelowEnough,
                _,
            )
            | (
                Fact::BatteryLow
                | Fact::BatteryFull
                | Fact::SimMissing
                | Fact::SimPinRequired
                | Fact::SimReady,
                false,
            ) => None,
        }
    }

    /// The settled charge; `None` until the battery was read once.
    fn charge(&self) -> Option<Charge> {
        let settled = |fact| self.facts.get(&fact).map(|settling| settling.settled);
        Some(Charge {
            short: settled(Fact::BatteryShort)?,
            plugged: settled(Fact::BatteryPlugged)?,
            recharged: settled(Fact::BatteryRecharged)?,
            enough: settled(Fact::BatteryEnough)?,
            below_enough: settled(Fact::BatteryBelowEnough)?,
        })
    }

    /// Whether a charge of `percent` can change a fact. The charge moves all the time, and
    /// between two of these levels it says nothing new.
    fn charge_counts(&self, percent: u32) -> bool {
        let passed = |percent: u32| {
            [ASK_AT + 1, CHARGED_UNSEEN_AT, ENOUGH_AT].map(|level| percent >= u32::from(level))
        };
        passed(percent) != passed(self.battery_percent.into())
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
        // Readings share the RPC connection while signals share the watch connection,
        // so a slow read never blocks signal reception and no extra sockets are opened.
        let (Ok(listening), Ok(reading)) = (
            self.buses
                .connect_watch(&self.environment, Bus::System)
                .await,
            self.connect(Bus::System, waits.call).await,
        ) else {
            log_debug(
                "no system bus: this machine has no device events",
                serde_json::json!({}),
            );
            return;
        };
        match Watcher::start(self, &listening, reading, waits.event_hold, signals).await {
            Ok(watcher) => watcher.run().await,
            Err(error) => log_debug(
                "the system bus refused to say what changes",
                serde_json::json!({"error": error_name(&error)}),
            ),
        }
    }
}

struct Watcher<'a> {
    services: &'a DeviceServices,
    reading: Connection,
    changes: SelectAll<Signals<Area>>,
    hold: Duration,
    signals: mpsc::Sender<DeviceSignal>,
    /// The services that run now. Only they are read: a call to a stopped one would start it.
    running: BTreeSet<Area>,
    /// The services whose facts may have changed since their last reading.
    changed: BTreeSet<Area>,
    /// The SIM is ready, so the default mobile data connection should be checked once
    /// NetworkManager is running and has taken up the modem device.
    default_data_pending: bool,
    present_told: bool,
    facts: Facts,
    /// The charge battery saving last went by.
    charge: Option<Charge>,
}

impl<'a> Watcher<'a> {
    async fn start(
        services: &'a DeviceServices,
        listening: &Connection,
        reading: Connection,
        hold: Duration,
        signals: mpsc::Sender<DeviceSignal>,
    ) -> zbus::Result<Self> {
        // The matches are added before the names are asked for, so no start is missed between.
        let mut streams = Vec::new();
        for area in Area::ALL {
            streams.extend(signals::follow(listening, area, area.watched()).await?);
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
            services,
            reading,
            changes: select_all(streams),
            hold,
            signals,
            changed: running.clone(),
            running,
            default_data_pending: false,
            present_told: false,
            facts: Facts::default(),
            charge: None,
        })
    }

    async fn run(mut self) {
        loop {
            let mut signals = Vec::new();
            if !self.present_told && !self.running.is_empty() {
                self.present_told = true;
                signals.push(DeviceSignal::Present);
            }
            let changed = std::mem::take(&mut self.changed);
            let check_default_data =
                changed.contains(&Area::Modem) || changed.contains(&Area::Network);
            for area in changed {
                if !self.running.contains(&area) {
                    continue;
                }
                if let Some(reading) = self.read(area).await {
                    signals.extend(self.facts.observe(area, reading, Instant::now()));
                }
            }
            if check_default_data
                && self.default_data_pending
                && self.running.contains(&Area::Modem)
                && self.running.contains(&Area::Network)
            {
                self.ensure_default_mobile_data().await;
            }
            signals.extend(self.facts.settle(Instant::now(), self.hold));
            // Before the signals: whether the person is asked about battery saving decides what
            // a low battery says.
            let charge = self.facts.charge();
            if charge != self.charge {
                self.charge = charge;
                if let Some(charge) = charge {
                    self.services
                        .battery_charge(charge, self.facts.battery_percent)
                        .await;
                }
            }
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
        match signals::told(area.watched(), message) {
            Told::Stopped => {
                self.running.remove(&area);
                if area == Area::Modem {
                    self.default_data_pending = false;
                }
                self.facts.stopped(area);
            }
            Told::Started { replaced } => {
                let known = !self.running.insert(area);
                // A service that started between the matches and the asking was found
                // running, and its first reading is already due: the signal of that same
                // start, queued meanwhile, asks for no second one.
                if !known || replaced {
                    self.changed.insert(area);
                }
            }
            // The only level the facts follow is the battery's charge.
            Told::Level { value, .. } if !self.facts.charge_counts(value) => {}
            Told::Changed | Told::Level { .. } => {
                self.changed.insert(area);
            }
            Told::Nothing => {}
        }
    }

    /// One reading of `area`'s service: every fact it has now. `None` when the service has
    /// nothing to say (a machine without a battery, a modem or an adapter) or does not answer.
    async fn read(&mut self, area: Area) -> Option<Vec<(Fact, bool)>> {
        match area {
            Area::Power => {
                let battery = power::battery(&self.reading).await?;
                self.facts.battery_percent = battery.percent;
                let charge = Charge::of(battery.percent, battery.state);
                Some(vec![
                    (Fact::BatteryLow, battery.low),
                    (Fact::BatteryFull, battery.full),
                    (Fact::BatteryShort, charge.short),
                    (Fact::BatteryPlugged, charge.plugged),
                    (Fact::BatteryRecharged, charge.recharged),
                    (Fact::BatteryEnough, charge.enough),
                    (Fact::BatteryBelowEnough, charge.below_enough),
                ])
            }
            Area::Modem => {
                let Some(sim) = mobile::Mobile::new(&self.reading).sim().await else {
                    self.default_data_pending = false;
                    return None;
                };
                self.default_data_pending = sim.ready;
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

    async fn ensure_default_mobile_data(&mut self) {
        match mobile::Mobile::new(&self.reading)
            .ensure_default_data()
            .await
        {
            Ok(mobile::DefaultData::Created) => {
                self.default_data_pending = false;
                log_info(
                    "the phone had no mobile connection: saved the default one with data on",
                    serde_json::json!({}),
                );
            }
            Ok(mobile::DefaultData::AlreadyExists | mobile::DefaultData::SimNotReady) => {
                self.default_data_pending = false;
            }
            Ok(mobile::DefaultData::WaitingForNetworkDevice) => {}
            Err(error) => log_warn(
                "could not save the default mobile connection",
                serde_json::json!({"error": error.to_string()}),
            ),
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
