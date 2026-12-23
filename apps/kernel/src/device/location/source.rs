use super::fixes;
use crate::local::{LocationPoint, LocationSource};
use crate::session::unix_epoch_ms;
use std::collections::HashMap;
use std::io::Read;
use std::time::Duration;
use zbus::{
    proxy::CacheProperties,
    zvariant::{OwnedObjectPath, OwnedValue},
    Connection, Proxy,
};

const MM: &str = "org.freedesktop.ModemManager1";
const LOCATION: &str = "org.freedesktop.ModemManager1.Modem.Location";
const RAW: u32 = 2;
const NMEA: u32 = 4;
// Only the local GeoClue static source. Starting its network providers could submit nearby
// networks or even GNSS fixes to a third party without an agent asking to send them.
pub(super) const STATIC: &str = "/etc/geolocation";

pub(super) enum Source<'a> {
    Gps {
        proxy: Proxy<'a>,
        added: u32,
        previous_rate: u32,
        rate: u32,
    },
    GeoClue,
}

fn unavailable(error: zbus::Error) -> String {
    log_refusal(&error);
    "The location service of this machine could not provide GPS. Check Location permissions and try again.".into()
}

/// The person reads plain words; the program and what it said go to the log.
fn log_refusal(error: &zbus::Error) {
    crate::device::log_warn(
        "ModemManager refused a GPS request",
        serde_json::json!({"error": crate::device::error_name(error)}),
    );
}

impl<'a> Source<'a> {
    pub(super) async fn open(bus: &'a Connection) -> Result<Self, String> {
        let manager = zbus::fdo::ObjectManagerProxy::builder(bus)
            .destination(MM)
            .map_err(unavailable)?
            .path("/org/freedesktop/ModemManager1")
            .map_err(unavailable)?
            .build()
            .await
            .map_err(unavailable)?;
        let devices = manager.get_managed_objects().await.unwrap_or_default();
        for (path, interfaces) in devices {
            if !interfaces.keys().any(|key| key.as_str() == LOCATION) {
                continue;
            }
            let proxy = proxy(bus, path).await?;
            let caps: u32 = proxy
                .get_property("Capabilities")
                .await
                .map_err(unavailable)?;
            let wanted = caps & (NMEA | RAW);
            if wanted == 0 {
                continue;
            }
            let enabled: u32 = proxy.get_property("Enabled").await.map_err(unavailable)?;
            let signals: bool = proxy
                .get_property("SignalsLocation")
                .await
                .map_err(unavailable)?;
            if signals {
                return Err("Another application is broadcasting modem location. Stop it before using private GPS.".into());
            }
            let previous_rate: u32 = proxy
                .get_property("GpsRefreshRate")
                .await
                .map_err(unavailable)?;
            let added = wanted & !enabled;
            if added != 0 {
                proxy
                    .call::<_, _, ()>("Setup", &(enabled | wanted, false))
                    .await
                    .map_err(unavailable)?;
            }
            return Ok(Self::Gps {
                proxy,
                added,
                previous_rate,
                rate: previous_rate,
            });
        }
        if tokio::fs::try_exists(STATIC).await.unwrap_or(false) {
            return Ok(Self::GeoClue);
        }
        Err(
            "No GPS receiver found. Connect a modem or configure GeoClue’s local location file."
                .into(),
        )
    }
    pub(super) async fn set_interval(&mut self, interval: u32) -> Result<(), String> {
        if let Self::Gps { proxy, rate, .. } = self {
            if *rate != interval {
                proxy
                    .call::<_, _, ()>("SetGpsRefreshRate", &(interval,))
                    .await
                    .map_err(unavailable)?;
                *rate = interval;
            }
        }
        Ok(())
    }
    pub(super) async fn fix(&self) -> Result<Option<LocationPoint>, String> {
        let Self::Gps { proxy, .. } = self else {
            let data = tokio::fs::read_to_string(STATIC)
                .await
                .map_err(|_| "Cannot read the local GeoClue location file.".to_owned())?;
            return fixes::geoclue(&data, unix_epoch_ms())
                .map(Some)
                .ok_or_else(|| {
                    "Check the latitude, longitude and accuracy in /etc/geolocation.".into()
                });
        };
        let mut sources: HashMap<u32, OwnedValue> =
            proxy.call("GetLocation", &()).await.map_err(unavailable)?;
        let now = unix_epoch_ms();
        if let Some(fix) = sources
            .remove(&NMEA)
            .and_then(|v| String::try_from(v).ok())
            .and_then(|data| fixes::nmea(&data, now))
        {
            return Ok(Some(fix));
        }
        let raw = sources
            .remove(&RAW)
            .and_then(|v| HashMap::<String, OwnedValue>::try_from(v).ok());
        Ok(raw.and_then(|mut data| {
            let time = String::try_from(data.remove("utc-time")?).ok()?;
            fixes::point(
                f64::try_from(data.remove("latitude")?).ok()?,
                f64::try_from(data.remove("longitude")?).ok()?,
                None,
                fixes::time(&time, now)?,
                LocationSource::Gps,
            )
        }))
    }
    pub(super) async fn close(self) -> Result<(), String> {
        if let Self::Gps {
            proxy,
            added,
            previous_rate,
            rate,
        } = self
        {
            let mut restored = true;
            if previous_rate != rate {
                restored = proxy
                    .call::<_, _, ()>("SetGpsRefreshRate", &(previous_rate,))
                    .await
                    .inspect_err(log_refusal)
                    .is_ok();
            }
            if added != 0 {
                let enabled: u32 = proxy.get_property("Enabled").await.map_err(unavailable)?;
                proxy
                    .call::<_, _, ()>("Setup", &(enabled & !added, false))
                    .await
                    .map_err(|error| {
                        log_refusal(&error);
                        "GPS did not switch off. Try again.".to_owned()
                    })?;
            }
            if !restored {
                return Err("Could not restore the GPS refresh rate. Try again.".into());
            }
        }
        Ok(())
    }
}
async fn proxy(bus: &Connection, path: OwnedObjectPath) -> Result<Proxy<'_>, String> {
    zbus::proxy::Builder::<Proxy<'_>>::new(bus)
        .destination(MM)
        .map_err(unavailable)?
        .path(path)
        .map_err(unavailable)?
        .interface(LOCATION)
        .map_err(unavailable)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(unavailable)
}

// Download the modem's configured assistance file without sending a position or a modem identifier.
pub(super) async fn assist(source: &Source<'_>) -> Result<(), String> {
    let Source::Gps { proxy, .. } = source else {
        return Ok(());
    };
    let types: u32 = proxy
        .get_property("SupportedAssistanceData")
        .await
        .map_err(unavailable)?;
    if types & 1 == 0 {
        return Ok(());
    }
    let servers: Vec<String> = proxy
        .get_property("AssistanceDataServers")
        .await
        .map_err(unavailable)?;
    if servers.is_empty() {
        return Ok(());
    }
    let bytes = tokio::task::spawn_blocking(move || {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(Duration::from_secs(5))
            .build();
        for url in servers
            .into_iter()
            .filter(|url| url.starts_with("https://"))
            .take(2)
        {
            let Ok(resp) = agent.get(&url).call() else {
                continue;
            };
            if resp.status() != 200 {
                continue;
            }
            let mut bytes = Vec::new();
            if resp
                .into_reader()
                .take(2_000_001)
                .read_to_end(&mut bytes)
                .is_ok()
                && (1..=2_000_000).contains(&bytes.len())
            {
                return Some(bytes);
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(|| "Assistance unavailable. Using standalone GPS.".to_owned())?;
    proxy
        .call::<_, _, ()>("InjectAssistanceData", &(bytes,))
        .await
        .map_err(|_| "Modem refused assistance. Using standalone GPS.".into())
}
