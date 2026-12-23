//! The change signals of a D-Bus service, as the device services follow them: which signals to
//! ask the bus for, and what one of them says. A follower names the properties it cares about,
//! so a service that reports a signal strength every second wakes nobody who does not show it.
use super::{error_name, log_debug, Bus, BusPool, DeviceEnvironment, Tell};
use futures_util::stream::{select_all, BoxStream};
use futures_util::StreamExt as _;
use std::collections::HashMap;
use std::time::Duration;
use tokio::time::Instant;
use zbus::message::Type;
use zbus::zvariant::Value;
use zbus::{Connection, MatchRule, Message, MessageStream};

/// Signals one match may hold while its follower is busy; the bus keeps what is past it.
const SIGNALS_QUEUED: usize = 64;
/// A level counts as changed once it is this far from where it last counted.
const LEVEL_STEP: u32 = 5;
/// Minimum interval between level-only wakeups per `(object, property)` so
/// flapping cellular/Wi-Fi signal quality does not trigger full D-Bus polls every 500ms.
const LEVEL_MIN_INTERVAL: Duration = Duration::from_secs(2);
/// Levels remembered at once; past it they are forgotten and each counts once again.
const LEVELS_REMEMBERED: usize = 512;

/// What tells that something followed of one service may have changed.
pub(super) struct Watched {
    /// The service's bus name and the name a person knows.
    pub(super) service: (&'static str, &'static str),
    pub(super) objects: Place,
    /// Each interface with the properties whose change counts.
    pub(super) properties: &'static [(&'static str, &'static [&'static str])],
    /// `(interface, property)` of a strength or a quality from 0 to 100: it moves all the time
    /// and counts only when it moved `LEVEL_STEP` points.
    pub(super) levels: &'static [(&'static str, &'static str)],
    /// `(interface, member)` of signals that are not a property change and always count.
    pub(super) signals: &'static [(&'static str, &'static str)],
    /// The path of the service's object manager, when followed objects come and go.
    pub(super) object_manager: Option<&'static str>,
}

/// Where the followed objects of a service are.
pub(super) enum Place {
    At(&'static str),
    Under(&'static str),
}

impl Watched {
    /// A service of which only its running is followed.
    pub(super) const fn running(service: (&'static str, &'static str)) -> Self {
        Self {
            service,
            objects: Place::At("/"),
            properties: &[],
            levels: &[],
            signals: &[],
            object_manager: None,
        }
    }
}

pub(super) type Signals<T> = BoxStream<'static, (T, zbus::Result<Message>)>;

/// Asks `bus` for every signal that tells a change of what `watched` follows, each marked with
/// `mark`. The service's start and stop are among them, so the matches outlive a restart.
pub(super) async fn follow<T: Copy + Send + 'static>(
    bus: &Connection,
    mark: T,
    watched: &'static Watched,
) -> zbus::Result<Vec<Signals<T>>> {
    let signal = |sender: &'static str, interface: &'static str, member: &'static str| {
        MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(sender)?
            .interface(interface)?
            .member(member)
    };
    let placed = |rule: zbus::match_rule::Builder<'static>| match watched.objects {
        Place::At(path) => rule.path(path),
        Place::Under(namespace) => rule.path_namespace(namespace),
    };
    let (service, _) = watched.service;
    let owner = signal(
        "org.freedesktop.DBus",
        "org.freedesktop.DBus",
        "NameOwnerChanged",
    )?
    .arg(0, service)?;
    let mut rules = vec![owner.build()];
    let mut interfaces: Vec<&'static str> = Vec::new();
    let with_properties = watched.properties.iter().map(|(interface, _)| *interface);
    let with_levels = watched.levels.iter().map(|(interface, _)| *interface);
    for interface in with_properties.chain(with_levels) {
        if interfaces.contains(&interface) {
            continue;
        }
        interfaces.push(interface);
        let changed = signal(
            service,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
        )?
        .arg(0, interface)?;
        rules.push(placed(changed)?.build());
    }
    for &(interface, member) in watched.signals {
        rules.push(placed(signal(service, interface, member)?)?.build());
    }
    if let Some(manager) = watched.object_manager {
        for member in ["InterfacesAdded", "InterfacesRemoved"] {
            let objects =
                signal(service, "org.freedesktop.DBus.ObjectManager", member)?.path(manager)?;
            rules.push(objects.build());
        }
    }
    let mut streams = Vec::with_capacity(rules.len());
    for rule in rules {
        let stream = MessageStream::for_match_rule(rule, bus, Some(SIGNALS_QUEUED)).await?;
        streams.push(stream.map(move |message| (mark, message)).boxed());
    }
    Ok(streams)
}

/// What one signal says about what `watched` follows.
pub(super) enum Told {
    /// The service started; `replaced` when another instance of it ran until now.
    Started {
        replaced: bool,
    },
    Stopped,
    Changed,
    /// Only a level moved: on which object, which one and to what.
    Level {
        object: String,
        property: &'static str,
        value: u32,
    },
    Nothing,
}

pub(super) fn told(watched: &'static Watched, message: &Message) -> Told {
    let header = message.header();
    let body = message.body();
    let interface = header.interface().map(|interface| interface.as_str());
    let Some(member) = header.member().map(|member| member.as_str()) else {
        return Told::Nothing;
    };
    match (interface, member) {
        (Some("org.freedesktop.DBus"), "NameOwnerChanged") => {
            match body.deserialize::<(&str, &str, &str)>() {
                Ok((_, _, "")) => Told::Stopped,
                Ok((_, old_owner, _)) => Told::Started {
                    replaced: !old_owner.is_empty(),
                },
                Err(_) => Told::Nothing,
            }
        }
        (Some("org.freedesktop.DBus.Properties"), "PropertiesChanged") => {
            type Changed<'m> = (&'m str, HashMap<&'m str, Value<'m>>, Vec<&'m str>);
            let Ok((interface, changed, invalidated)) = body.deserialize::<Changed<'_>>() else {
                return Told::Nothing;
            };
            let names =
                |property: &&str| changed.contains_key(property) || invalidated.contains(property);
            let counts = watched
                .properties
                .iter()
                .filter(|(name, _)| *name == interface)
                .any(|(_, properties)| properties.iter().any(names));
            if counts {
                return Told::Changed;
            }
            let level = watched
                .levels
                .iter()
                .filter(|(name, _)| *name == interface)
                .find_map(|(_, property)| Some((*property, changed.get(property)?)));
            match level {
                Some((property, value)) => match (header.path(), level_of(value)) {
                    (Some(object), Some(value)) => Told::Level {
                        object: object.to_string(),
                        property,
                        value,
                    },
                    // A level this cannot read is taken at its word.
                    _ => Told::Changed,
                },
                None => Told::Nothing,
            }
        }
        (Some("org.freedesktop.DBus.ObjectManager"), "InterfacesAdded" | "InterfacesRemoved") => {
            Told::Changed
        }
        (Some(interface), member) => {
            let counts = watched
                .signals
                .iter()
                .any(|(name, signal)| *name == interface && *signal == member);
            if counts {
                Told::Changed
            } else {
                Told::Nothing
            }
        }
        (None, _) => Told::Nothing,
    }
}

/// A level as its service writes it: a byte, a number, a percentage with decimals, or a number followed by whether it is
/// recent, as ModemManager's signal quality.
fn level_of(value: &Value<'_>) -> Option<u32> {
    match value {
        Value::U8(level) => Some(u32::from(*level)),
        Value::U32(level) => Some(*level),
        Value::F64(level) => Some(level.round().max(0.0) as u32),
        Value::Structure(parts) => level_of(parts.fields().first()?),
        _ => None,
    }
}

/// Says `tell.changed()` for every change of what `watched` follows on `bus`, until the bus is
/// gone. Ends at once on a machine without that bus.
pub(super) async fn tell_changes(
    environment: &DeviceEnvironment,
    buses: &BusPool,
    bus: Bus,
    watched: &'static [Watched],
    tell: &Tell,
) {
    let Ok(bus) = buses.connect_watch(environment, bus).await else {
        return;
    };
    let mut streams = Vec::new();
    for (index, watched) in watched.iter().enumerate() {
        match follow(&bus, index, watched).await {
            Ok(followed) => streams.extend(followed),
            Err(error) => {
                log_debug(
                    "the bus refused to say what changes",
                    serde_json::json!({"service": watched.service.1, "error": error_name(&error)}),
                );
                return;
            }
        }
    }
    let mut changes = select_all(streams);
    // What changed while the bus was being asked for these signals reached nobody: said once,
    // so whoever watches reads what is so now.
    tell.changed();
    // Where and when each level last counted, plus any rate-limited trailing value.
    let mut levels: HashMap<(String, &'static str), (u32, Instant)> = HashMap::new();
    let mut pending_levels: HashMap<(String, &'static str), u32> = HashMap::new();
    loop {
        let next_due = pending_levels
            .keys()
            .filter_map(|key| levels.get(key).map(|(_, at)| *at + LEVEL_MIN_INTERVAL))
            .min();
        tokio::select! {
            item = changes.next() => {
                let Some((index, message)) = item else { break };
                let Ok(message) = message else { continue };
                match told(&watched[index], &message) {
                    Told::Started { .. } | Told::Stopped => {
                        levels.clear();
                        pending_levels.clear();
                        tell.changed();
                    }
                    Told::Changed => tell.changed(),
                    Told::Level {
                        object,
                        property,
                        value,
                    } => {
                        if levels.len() >= LEVELS_REMEMBERED {
                            levels.clear();
                            pending_levels.clear();
                        }
                        let key = (object, property);
                        let now = Instant::now();
                        match levels.get(&key).copied() {
                            None => {
                                levels.insert(key, (value, now));
                                tell.changed();
                            }
                            Some((counted, last_at)) => {
                                if counted.abs_diff(value) < LEVEL_STEP {
                                    pending_levels.remove(&key);
                                } else if now.saturating_duration_since(last_at) >= LEVEL_MIN_INTERVAL {
                                    pending_levels.remove(&key);
                                    levels.insert(key, (value, now));
                                    tell.changed();
                                } else {
                                    pending_levels.insert(key, value);
                                }
                            }
                        }
                    }
                    Told::Nothing => {}
                }
            }
            () = async {
                match next_due {
                    Some(due) => tokio::time::sleep_until(due).await,
                    None => std::future::pending().await,
                }
            } => {
                let now = Instant::now();
                let mut changed = false;
                pending_levels.retain(|key, value| {
                    let Some((counted, at)) = levels.get_mut(key) else {
                        return false;
                    };
                    if now < *at + LEVEL_MIN_INTERVAL {
                        return true;
                    }
                    *counted = *value;
                    *at = now;
                    changed = true;
                    false
                });
                if changed {
                    tell.changed();
                }
            }
        }
    }
}
