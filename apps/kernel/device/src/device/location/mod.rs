//! Coordinates stay in the local process. Only explicit current/track responses contain points.
use super::{Bus, DeviceEnvironment, DeviceServices, MODEM};
use crate::error::DaemonError;
use crate::local::{
    DeviceAvailability, DeviceResult, LocationCommand, LocationPoint, LocationResult, LocationTrack,
};
use crate::session::unix_epoch_ms;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{oneshot, watch, Mutex};
use zbus::fdo::DBusProxy;
mod fixes;
mod source;
#[cfg(test)]
mod tests;

const SWITCH: &str = "location-enabled.json";
const PAGE: usize = 100;
#[derive(Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
struct Settings {
    enabled: bool,
    allow_agents: bool,
}

pub async fn availability(bus: &Result<DBusProxy<'static>, String>) -> DeviceAvailability {
    if std::path::Path::new(source::STATIC).is_file() {
        return DeviceAvailability::Available {
            service: "GeoClue".into(),
        };
    }
    super::running(bus, MODEM).await
}

fn error(message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: "device_location".into(),
        message: message.into(),
    }
}

#[derive(Default)]
pub struct Controller {
    state: Arc<Mutex<State>>,
    changed: watch::Sender<u64>,
    // Dropping the service also wakes a sleeping worker so it can restore the modem.
    cancel: watch::Sender<()>,
}

#[derive(Default)]
struct State {
    // Read once. A failed save must never restore a permission from disk.
    settings: Option<Settings>,
    storage_issue: Option<String>,
    active: Option<Active>,
    run: Option<Run>,
    issue: Option<String>,
}
struct Active {
    agent: Option<String>,
    interval: Option<u32>,
    stopping: bool,
}
struct Run {
    started: u64,
    ended: Option<u64>,
    first_fix_wait_ms: Option<u64>,
    points: Vec<LocationPoint>,
    meters: f64,
}

impl Run {
    fn new() -> Self {
        Self {
            started: unix_epoch_ms(),
            ended: None,
            first_fix_wait_ms: None,
            points: vec![],
            meters: 0.,
        }
    }
    fn push(&mut self, point: LocationPoint) {
        if let Some(last) = self.points.last() {
            if point.time_ms <= last.time_ms {
                return;
            }
            self.meters += fixes::meters(last, &point);
        }
        if self.points.is_empty() {
            self.first_fix_wait_ms = Some(unix_epoch_ms().saturating_sub(self.started));
        }
        self.points.push(point)
    }
    fn read(&self, offset: usize, out: &mut LocationResult) -> Result<(), DaemonError> {
        if offset > self.points.len() {
            return Err(error("Choose an offset within this track."));
        }
        let end = (offset + PAGE).min(self.points.len());
        out.points = self.points[offset..end].to_vec();
        let elapsed_s = self
            .ended
            .unwrap_or_else(unix_epoch_ms)
            .saturating_sub(self.started)
            / 1000;
        out.track = Some(LocationTrack {
            first_fix_wait_ms: self.first_fix_wait_ms,
            first_accuracy_m: self.points.first().and_then(|p| p.accuracy_m),
            first_accuracy_estimated: self.points.first().is_some_and(|p| p.accuracy_estimated),
            first_source: self.points.first().map(|p| p.source),
            started_ms: self.started,
            elapsed_s,
            distance_m: self.meters.round() as u64,
            pace_s_per_km: (self.meters >= 1.)
                .then(|| (elapsed_s as f64 * 1000. / self.meters).round() as u64),
            point_count: self.points.len() as u32,
            next_offset: (end < self.points.len()).then_some(end as u32),
        });
        Ok(())
    }
}

impl State {
    fn status(&self) -> LocationResult {
        let settings = self.settings.unwrap_or_default();
        let active = self.active.as_ref();
        LocationResult {
            enabled: settings.enabled,
            allow_agents: settings.allow_agents,
            in_use: active.is_some(),
            tracking: active.is_some_and(|a| a.interval.is_some()),
            actor: active.map(|a| a.agent.clone().unwrap_or_else(|| "You".into())),
            interval_s: active.and_then(|a| a.interval),
            issue: self.storage_issue.clone().or_else(|| self.issue.clone()),
            ..Default::default()
        }
    }
}

impl Controller {
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

fn result(location: LocationResult) -> DeviceResult {
    DeviceResult::Location {
        location: Box::new(location),
    }
}

impl DeviceServices {
    /// When the tracking that runs now began.
    pub async fn tracking_began_ms(&self) -> Option<u64> {
        let state = self.location.state.lock().await;
        let tracks = (state.active.as_ref()).is_some_and(|a| a.interval.is_some() && !a.stopping);
        state.run.as_ref().filter(|_| tracks).map(|run| run.started)
    }

    /// Another one, begun since, goes on.
    pub async fn stop_tracking_that_began(&self, began_ms: u64) {
        if self.tracking_began_ms().await == Some(began_ms) {
            // It may have ended by itself meanwhile.
            let _ = self.location_for(LocationCommand::Stop {}, None).await;
        }
    }

    pub async fn location_for(
        &self,
        cmd: LocationCommand,
        agent: Option<String>,
    ) -> Result<DeviceResult, DaemonError> {
        let ctl = &self.location;
        let mut state = ctl.state.lock().await;
        if state.settings.is_none() && !matches!(cmd, LocationCommand::Stop {}) {
            match self.setting(SWITCH).await {
                Ok(settings) => state.settings = Some(settings),
                Err(_) => {
                    state.settings = Some(Settings::default());
                    state.storage_issue = Some(
                        "Could not read Location settings. Both switches are off. Check storage and save again.".into()
                    );
                }
            }
        }
        let mut settings = state.settings.unwrap_or_default();
        let mut saved = Ok(());
        match cmd {
            LocationCommand::Status {} => return Ok(result(state.status())),
            LocationCommand::SetEnabled { enabled: on }
            | LocationCommand::SetAgents { allowed: on } => {
                if agent.is_some() {
                    return Err(error("Only the person can change Location settings."));
                }
                if matches!(cmd, LocationCommand::SetAgents { .. }) {
                    settings.allow_agents = on;
                } else {
                    settings.enabled = on;
                }
                // Deny and wake sampling before any I/O. Grants require a successful save.
                if !on {
                    state.settings = Some(settings);
                    if !settings.enabled {
                        state.run = None;
                        state.issue = None;
                    }
                    if let Some(active) = &mut state.active {
                        if !settings.enabled || active.agent.is_some() {
                            active.stopping = true;
                            ctl.cancel.send_replace(());
                        }
                    }
                }
                saved = self.save_setting(SWITCH, &settings).await;
                if saved.is_ok() {
                    state.settings = Some(settings);
                    state.storage_issue = None;
                } else {
                    state.storage_issue = Some(
                        "Location settings were not saved. Check storage and retry before restarting.".into()
                    );
                }
            }
            _ if agent.is_some() && !settings.allow_agents => {
                return Err(error(
                    "Agent location access is off in Settings and Control Center.",
                ));
            }
            _ if !settings.enabled => {
                return Err(error(
                    "Turn on Location in Settings or Control Center first.",
                ))
            }
            LocationCommand::Track { .. } | LocationCommand::Summary {} => {
                let mut out = state.status();
                let run = state
                    .run
                    .as_ref()
                    .ok_or_else(|| error("Start tracking first."))?;
                let offset = match cmd {
                    LocationCommand::Track { offset } => offset as usize,
                    _ => run.points.len(),
                };
                run.read(offset, &mut out)?;
                return Ok(result(out));
            }
            LocationCommand::Stop {} => {
                let a = state
                    .active
                    .as_mut()
                    .ok_or_else(|| error("Location is already idle."))?;
                a.stopping = true;
                ctl.cancel.send_replace(());
            }
            LocationCommand::Start { .. } | LocationCommand::Current {} => {
                if let Some(a) = &state.active {
                    if matches!(cmd, LocationCommand::Current {})
                        && !a.stopping
                        && a.interval.is_some()
                    {
                        let mut out = state.status();
                        let last = state
                            .run
                            .as_ref()
                            .and_then(|r| r.points.last())
                            .filter(|p| fixes::fresh(p.time_ms, unix_epoch_ms()));
                        out.points.push(
                            last.ok_or_else(|| {
                                error("Waiting for a fresh fix. Move outdoors and try again.")
                            })?
                            .clone(),
                        );
                        return Ok(result(out));
                    }
                    return Err(error("Location is busy. Stop the active request first."));
                }
                let interval = match cmd {
                    LocationCommand::Start { interval_s } if (1..=3600).contains(&interval_s) => {
                        Some(interval_s)
                    }
                    LocationCommand::Start { .. } => {
                        return Err(error("Choose an interval of 1 to 3600 seconds."))
                    }
                    _ => None,
                };
                let (reply, answer) = oneshot::channel();
                state.issue = None;
                state.active = Some(Active {
                    agent: agent.clone(),
                    interval,
                    stopping: false,
                });
                if interval.is_some() {
                    state.run = Some(Run::new())
                }
                let task = Sampling {
                    env: self.environment.clone(),
                    state: ctl.state.clone(),
                    changed: ctl.changed.clone(),
                    stop: ctl.cancel.subscribe(),
                    interval,
                };
                tokio::spawn(task.run(reply));
                ctl.changed.send_modify(|v| *v += 1);
                if interval.is_none() {
                    drop(state);
                    let fix = answer
                        .await
                        .map_err(|_| error("Location was interrupted. Try again."))??;
                    let state = ctl.state.lock().await;
                    let settings = state.settings.unwrap_or_default();
                    if !settings.enabled || (agent.is_some() && !settings.allow_agents) {
                        return Err(error("Location is off."));
                    }
                    let mut out = state.status();
                    out.points.push(fix);
                    return Ok(result(out));
                }
                return Ok(result(state.status()));
            }
        }
        ctl.changed.send_modify(|v| *v += 1);
        let mut changes = ctl.subscribe();
        while state.active.as_ref().is_some_and(|a| a.stopping) {
            drop(state);
            changes
                .changed()
                .await
                .map_err(|_| error("Location service stopped."))?;
            state = ctl.state.lock().await;
        }
        saved?;
        Ok(result(state.status()))
    }
}

struct Sampling {
    env: DeviceEnvironment,
    state: Arc<Mutex<State>>,
    changed: watch::Sender<u64>,
    stop: watch::Receiver<()>,
    interval: Option<u32>,
}

enum Sample {
    Finished(Option<LocationPoint>),
    Sleep(u64),
}

fn cadence(requested: u32, low: bool) -> u32 {
    if low {
        requested.max(15)
    } else {
        requested
    }
}

impl Sampling {
    async fn run(mut self, reply: oneshot::Sender<Result<LocationPoint, DaemonError>>) {
        let outcome = self.collect().await;

        let mut state = self.state.lock().await;
        if let Some(run) = state.run.as_mut().filter(|_| self.interval.is_some()) {
            run.ended = Some(unix_epoch_ms())
        }
        let cancelled = state.active.take().is_some_and(|a| a.stopping);
        state.issue = outcome.as_ref().err().cloned();
        self.changed.send_modify(|v| *v += 1);
        if cancelled {
            let _ = reply.send(Err(error("Location request stopped.")));
            return;
        }
        let _ = reply.send(match outcome {
            Ok(Some(point)) => Ok(point),
            Ok(None) => Err(error("Location request stopped.")),
            Err(msg) => Err(error(&msg)),
        });
    }
    async fn record(&self, point: LocationPoint) -> Result<bool, String> {
        let mut state = self.state.lock().await;
        // An Off request can acquire this lock while a fix is in flight.
        if state.active.as_ref().is_none_or(|a| a.stopping)
            || self.stop.has_changed().unwrap_or(true)
        {
            return Ok(false);
        }
        if let Some(run) = state.run.as_mut() {
            if run.points.len() >= 86400 {
                return Err("Track full. Read the log and start a new run.".into());
            }
            run.push(point);
        }
        Ok(true)
    }

    async fn collect(&mut self) -> Result<Option<LocationPoint>, String> {
        let bus = self
            .env
            .connect(Bus::System, Duration::from_secs(5))
            .await
            .map_err(|_| "Cannot reach the system location service.".to_owned())?;
        loop {
            if self.stop.has_changed().unwrap_or(true) {
                return Ok(None);
            }
            let mut source = source::Source::open(&bus).await?;
            let res = self.sample(&bus, &mut source).await;
            source.close().await?;
            match res? {
                Sample::Finished(point) => return Ok(point),
                Sample::Sleep(seconds) => tokio::select! {
                    _ = self.stop.changed() => return Ok(None),
                    _ = tokio::time::sleep(Duration::from_secs(seconds)) => {}
                },
            }
        }
    }
    async fn sample(
        &mut self,
        bus: &zbus::Connection,
        source: &mut source::Source<'_>,
    ) -> Result<Sample, String> {
        if self.stop.has_changed().unwrap_or(true) {
            return Ok(Sample::Finished(None));
        }
        let first = self
            .state
            .lock()
            .await
            .run
            .as_ref()
            .is_none_or(|run| run.points.is_empty());
        if self.interval.is_none() || first {
            tokio::select! {
                _ = self.stop.changed() => return Ok(Sample::Finished(None)),
                assist = source::assist(source) => {
                    if let Err(message) = assist {
                        self.state.lock().await.issue = Some(message);
                        self.changed.send_modify(|v| *v += 1);
                    }
                }
            }
        }
        let mut next_power = tokio::time::Instant::now();
        let mut interval = self.interval.unwrap_or(1);
        let mut last_fix = tokio::time::Instant::now();
        loop {
            if self.stop.has_changed().unwrap_or(true) {
                return Ok(Sample::Finished(None));
            }
            if self.interval.is_some() && tokio::time::Instant::now() >= next_power {
                let low = super::power::battery(bus)
                    .await
                    .is_some_and(|b| b.low || b.percent <= 15);
                interval = cadence(self.interval.unwrap_or(1), low);
                let mut state = self.state.lock().await;
                if let Some(active) = state.active.as_mut() {
                    if active.interval != Some(interval) {
                        active.interval = Some(interval);
                        self.changed.send_modify(|v| *v += 1);
                    }
                }
                next_power = tokio::time::Instant::now() + Duration::from_secs(60);
            }
            // Long intervals release GPS altogether after each sample. Acquire at
            // the normal rate when waking so an old reading cannot stall a new fix.
            source
                .set_interval(if interval >= 60 { 1 } else { interval })
                .await?;
            let point = tokio::select! {
             _ = self.stop.changed() => return Ok(Sample::Finished(None)),
             point = source.fix() => point?,
            };
            let mut delay = 1;
            if let Some(point) = point {
                if self.stop.has_changed().unwrap_or(true) {
                    return Ok(Sample::Finished(None));
                }
                if self.interval.is_none() {
                    return Ok(Sample::Finished(Some(point)));
                }
                if !self.record(point).await? {
                    return Ok(Sample::Finished(None));
                }
                last_fix = tokio::time::Instant::now();
                if interval >= 60 {
                    return Ok(Sample::Sleep(interval.into()));
                }
                delay = interval;
            } else if last_fix.elapsed() > Duration::from_secs(90 + u64::from(interval.min(59))) {
                return Err("No fresh location fix. Move outdoors and try again.".into());
            }
            tokio::select! {
              _ = self.stop.changed() => return Ok(Sample::Finished(None)),
              _ = tokio::time::sleep(Duration::from_secs(u64::from(delay))) => {}
            }
        }
    }
}
