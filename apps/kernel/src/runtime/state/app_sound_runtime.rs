// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1764: moves the browser host that sounds for an App. One task follows a sound while it runs and ends with it;
//! a paused or finished sound costs nothing.
use super::*;
use crate::runtime::{
    app_device_sound_broker::{error, SoundCommand},
    app_sound::{
        file_type, station_url, AppSounds, Begin, HostSound, Next, Place, SoundSource, SoundState,
    },
    browser_controller_process::controller_failure_code,
    command::{KernelCaller, KernelCommand},
};
use chariox_app_runtime::wire::RemoteError;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

/// How long Play waits for real sound: starting the browser, then the station's own ten seconds.
const START_WAIT: Duration = Duration::from_secs(20);
/// The host answers a parked question at the latest after this; a change is told at once.
const HOST_WAIT_MS: u64 = 10_000;
/// A screen that reloads or connects again within this time goes on playing.
const SCREEN_GRACE: Duration = Duration::from_secs(10);
/// How long one read for a screen elsewhere waits for sound; also how long a pause goes unnoticed by its reader.
const FRAMES_WAIT_MS: u64 = 2_000;

/// An App's or a station's words on one line.
fn plain_line(text: &str) -> String {
    text.split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

impl KernelRuntimeState {
    pub(in crate::runtime) fn app_sounds(&self) -> &AppSounds {
        &self.owned.app_sounds
    }

    /// Which screen this is: `None` for one that is no person's.
    pub(crate) fn sound_place(&self, caller: &KernelCaller, same_computer: bool) -> Option<Place> {
        let client = crate::runtime::ui_surface::person_client(caller)?;
        let device = self.device_services();
        let own = same_computer
            || caller
                .public_key_thumbprint
                .as_deref()
                .is_some_and(|thumbprint| device.is_device_screen_thumbprint(thumbprint));
        Some(Place {
            person: self.provider_account_authority_owner_user_id(&client.person),
            screen: (!own).then_some(client.id),
        })
    }

    /// The person writes to an agent: what it starts is heard where they are.
    pub(crate) fn note_sound_place(&self, command: &KernelCommand) {
        if let Some(place) = self.sound_place(&command.caller, command.same_computer) {
            self.app_sounds().used(place);
        }
    }

    pub(crate) fn sound_screen_opens(&self, place: Place) -> u64 {
        self.app_sounds().listens(place)
    }

    pub(crate) fn sound_screen_closes(&self, listener: u64) {
        self.app_sounds().leaves(listener);
        let Ok(tasks) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let runtime = self.clone();
        tasks.spawn(async move {
            tokio::time::sleep(SCREEN_GRACE).await;
            for (owner, run) in runtime.app_sounds().gone(listener) {
                runtime
                    .tell_sound_host(&owner, run, json!({ "action": "pause" }))
                    .await;
            }
        });
    }

    /// Returns once this screen is the one to play, with whose sound it is.
    pub(crate) async fn sound_for_screen(&self, listener: u64) -> String {
        let sounds = self.app_sounds();
        loop {
            let revision = sounds.revision();
            if let Some(owner) = sounds.hears(listener) {
                return owner;
            }
            sounds
                .wait_change(revision, Duration::from_secs(3600))
                .await;
        }
    }

    pub(crate) fn screen_hears(&self, listener: u64) -> bool {
        self.app_sounds().hears(listener).is_some()
    }

    /// The next frames of what `owner` plays. `None`: nothing is recorded now.
    pub(crate) async fn sound_frames(&self, owner: &str) -> Option<Vec<Value>> {
        let host = self.owned.kernel_browser_host.clone();
        let user = self.provider_account_authority_owner_user_id(owner);
        let read = json!({ "action": "frames", "wait_ms": FRAMES_WAIT_MS });
        let told = tokio::task::spawn_blocking(move || host.sound(&user, &read))
            .await
            .ok()?
            .ok()??;
        if told["listening"].as_bool() != Some(true) {
            return None;
        }
        told["frames"].as_array().cloned()
    }

    pub(crate) async fn wait_app_sound(
        &self,
        owner: &str,
        installation: &str,
        since: u64,
        wait: Duration,
    ) -> Result<Value, RemoteError> {
        self.has_sound()?;
        self.app_sounds().wait_change(since, wait).await;
        Ok(self.app_sounds().status(owner, installation))
    }

    /// What this device's own screen shows of it while it is locked.
    pub(crate) fn lock_screen_sound(
        &self,
        caller: &KernelCaller,
    ) -> Option<crate::local::LockScreenSound> {
        let shown = self
            .app_sounds()
            .on_lock_screen(&self.sound_place(caller, true)?, Instant::now())?;
        Some(crate::local::LockScreenSound {
            title: plain_line(&shown.title),
            line: plain_line(&shown.line),
            playing: shown.playing,
        })
    }

    /// Pause or Play there. Answers at once: the lock screen follows its feed, and nobody waits for the sound to start.
    pub(crate) async fn press_sound_on_lock_screen(
        &self,
        caller: &KernelCaller,
        from_device_screen: bool,
        plays: bool,
    ) -> Result<(), DaemonError> {
        let place = self
            .sound_place(caller, true)
            .filter(|_| from_device_screen)
            .ok_or_else(|| DaemonError::MachineRequest {
                code: "device_screen_only".into(),
                message: "Only this device's own screen can do this. Use the App that plays."
                    .into(),
            })?;
        let sounds = self.app_sounds();
        // It may have ended while the finger was on its way.
        let Some(shown) = sounds.on_lock_screen(&place, Instant::now()) else {
            return Ok(());
        };
        let (owner, app) = (shown.user, shown.installation);
        if plays {
            sounds.used(place.clone());
            if let Some(run) = sounds.resume(&owner, &app, place).flatten() {
                self.follow_app_sound(owner, run);
            }
        } else if let Some(run) = sounds.pause(&owner, &app).flatten() {
            self.tell_sound_host(&owner, run, json!({ "action": "pause" }))
                .await;
        }
        Ok(())
    }

    pub(crate) fn sound_revision(&self) -> u64 {
        self.app_sounds().revision()
    }

    /// Returns once a locked screen may have something else to show about what plays.
    pub(crate) async fn lock_screen_sound_changes(&self, since: u64) {
        const LONG: Duration = Duration::from_secs(24 * 3600);
        let sounds = self.app_sounds();
        let wait = sounds
            .lock_screen_changes_in(Instant::now())
            .unwrap_or(LONG);
        sounds.wait_change(since, wait).await;
    }

    fn has_sound(&self) -> Result<(), RemoteError> {
        if self.slice_kernel_id().is_some() {
            return Err(error(
                "UNAVAILABLE",
                "This machine has no sound of its own.",
            ));
        }
        Ok(())
    }

    pub(crate) async fn app_sound(
        &self,
        owner: &str,
        installation: &str,
        command: SoundCommand,
    ) -> Result<Value, RemoteError> {
        command.check()?;
        self.has_sound()?;
        let sounds = self.app_sounds().clone();
        let place = sounds.place(&self.provider_account_authority_owner_user_id(owner));
        let nothing = || error("NOTHING_PLAYS", "Nothing was played yet.");
        let mut started = None;
        match command {
            SoundCommand::Play { list } => started = sounds.play(owner, installation, place, list),
            SoundCommand::Next {} | SoundCommand::Previous {} => {
                if let Some(direction) = command.direction() {
                    started = sounds
                        .step(owner, installation, place, direction)
                        .ok_or_else(nothing)?;
                }
            }
            SoundCommand::Resume {} => {
                started = sounds
                    .resume(owner, installation, place)
                    .ok_or_else(nothing)?;
            }
            SoundCommand::Pause {} => {
                if let Some(run) = sounds.pause(owner, installation).ok_or_else(nothing)? {
                    self.tell_sound_host(owner, run, json!({ "action": "pause" }))
                        .await;
                }
            }
            SoundCommand::Seek { position_ms } => {
                let moves = sounds
                    .seek(owner, installation, position_ms)
                    .ok_or_else(nothing)?
                    .map_err(|why| error("INVALID_ARGUMENT", why))?;
                let _turn = sounds.turn().await;
                if let Some(run) = moves.filter(|run| sounds.seeks(owner, *run, position_ms)) {
                    self.tell_sound_host(
                        owner,
                        run,
                        json!({ "action": "seek", "position_ms": position_ms }),
                    )
                    .await;
                }
            }
            SoundCommand::Volume { volume } => {
                let told = sounds
                    .volume(owner, installation, volume)
                    .ok_or_else(nothing)?;
                if let Some(run) = told {
                    self.set_sound_volume(owner, run).await;
                }
            }
            SoundCommand::Stop {} => self.stop_app_sound(owner, installation).await,
            SoundCommand::Status {} => {}
        }
        if let Some(run) = started {
            self.follow_app_sound(owner.to_owned(), run);
            self.sound_settles(owner, installation).await;
        }
        Ok(sounds.status(owner, installation))
    }

    /// The App is gone or lost its folder: its sound ends too.
    pub(super) async fn stop_app_sound(&self, owner: &str, installation: &str) {
        if let Some(run) = self.app_sounds().stop(owner, installation) {
            self.tell_sound_host(owner, run, json!({ "action": "stop" }))
                .await;
        }
    }

    /// The person took this folder back: what plays from it ends, also a song that is paused.
    pub(super) async fn stop_sound_of_folder(&self, owner: &str, installation: &str, folder: &str) {
        if self.app_sounds().plays_from(owner, installation, folder) {
            self.stop_app_sound(owner, installation).await;
        }
    }

    /// The first ring pauses what plays; it goes on once no call is open. The ring never waits for it.
    pub(super) fn app_sound_for_calls(&self) {
        let change = self
            .app_sounds()
            .call(!self.owned.calls.open_calls().is_empty());
        for (owner, run) in change.pause {
            let runtime = self.clone();
            tokio::spawn(async move {
                runtime
                    .tell_sound_host(&owner, run, json!({ "action": "pause" }))
                    .await;
            });
        }
        for (owner, run) in change.start {
            self.follow_app_sound(owner, run);
        }
    }

    fn follow_app_sound(&self, owner: String, mut run: u64) {
        let runtime = self.clone();
        tokio::spawn(async move {
            let sounds = runtime.app_sounds().clone();
            while let Some(begin) = sounds.begin(&owner, run) {
                let sent = begin.volume;
                let mut told = runtime.start_sound(&owner, run, begin).await;
                // Turned down while the song was on its way.
                if sounds.volume_since(&owner, run, sent).is_some() {
                    runtime.set_sound_volume(&owner, run).await;
                }
                loop {
                    let signal = told.signal;
                    match sounds.told(&owner, run, told) {
                        Next::Watch => told = runtime.watch_sound(&owner, signal).await,
                        Next::Start(next) => {
                            run = next;
                            break;
                        }
                        Next::Retry(wait) => {
                            tokio::time::sleep(wait).await;
                            break;
                        }
                        Next::Finished => return,
                        // The pause may have come while no browser ran yet to hear it.
                        Next::Superseded => return runtime.quiet_sound(&owner).await,
                    }
                }
            }
            // Its screen is not open: what played before, perhaps elsewhere, ends too.
            runtime.quiet_sound(&owner).await;
        });
    }

    async fn quiet_sound(&self, owner: &str) {
        if let Some((action, run)) = self.app_sounds().quiet(owner) {
            self.tell_sound_host(owner, run, json!({ "action": action }))
                .await;
        }
    }

    async fn sound_settles(&self, owner: &str, installation: &str) {
        let sounds = self.app_sounds();
        let _ = tokio::time::timeout(START_WAIT, async {
            loop {
                let revision = sounds.revision();
                if !sounds.starts(owner, installation) {
                    return;
                }
                sounds.wait_change(revision, START_WAIT).await;
            }
        })
        .await;
    }

    async fn start_sound(&self, owner: &str, run: u64, begin: Begin) -> HostSound {
        let source = match self.sound_source(owner, &begin).await {
            Ok(source) => source,
            Err(reason) => {
                // The new sound never reaches the host: what played before ends here.
                let stop = json!({ "action": "stop", "run": run });
                let _ = self.sound_host(owner, stop).await;
                return HostSound::failed(reason);
            }
        };
        let play = json!({ "action": "play", "run": run, "source": source, "position_ms": begin.position_ms, "volume": begin.volume, "listener": begin.listener });
        if let Some(told) = self.sound_host(owner, play.clone()).await {
            return told;
        }
        // No browser runs: the ordinary start of the person's own.
        let user = self.provider_account_authority_owner_user_id(owner);
        if self
            .kernel_browser_operation(&user, None, "host.browser", json!({ "op": "start" }))
            .await
            .is_err()
        {
            return HostSound::failed("browser_stopped");
        }
        self.ask_sound_host(owner, play).await
    }

    /// Looked up each time it plays: the folder may be taken back, and a name may lead elsewhere now.
    async fn sound_source(&self, owner: &str, begin: &Begin) -> Result<Value, &'static str> {
        match begin.item.source.clone() {
            SoundSource::Station { url } => {
                let checked = url.clone();
                let public = tokio::task::spawn_blocking(move || {
                    station_url(&checked)
                        .is_ok_and(|url| crate::skill::source_access::leads_to_public_host(&url))
                })
                .await
                .unwrap_or(false);
                if !public {
                    return Err("no_answer");
                }
                Ok(json!({ "kind": "stream", "url": url }))
            }
            SoundSource::Song { grant_id, path } => {
                let Some(file_type) = file_type(&path) else {
                    return Err("cannot_play");
                };
                let grants = self.app_control().folder_grants().clone();
                let (owner, installation) = (owner.to_owned(), begin.installation.clone());
                let file = tokio::task::spawn_blocking(move || {
                    grants
                        .open_verified_folder(&owner, &installation, &grant_id, false)?
                        .host_file(&path)
                })
                .await
                .map_err(|_| "file_missing")?
                .map_err(|_| "file_missing")?;
                let path = file.path.to_str().ok_or("file_missing")?;
                Ok(json!({
                    "kind": "file", "path": path, "type": file_type,
                    "device": file.device.to_string(), "inode": file.inode.to_string(),
                }))
            }
        }
    }

    async fn watch_sound(&self, owner: &str, signal: u64) -> HostSound {
        self.ask_sound_host(
            owner,
            json!({ "action": "wait", "after": signal, "wait_ms": HOST_WAIT_MS }),
        )
        .await
    }

    async fn ask_sound_host(&self, owner: &str, params: Value) -> HostSound {
        self.sound_host(owner, params)
            .await
            .unwrap_or_else(|| HostSound::failed("browser_stopped"))
    }

    /// `None`: no browser runs.
    async fn sound_host(&self, owner: &str, params: Value) -> Option<HostSound> {
        let host = self.owned.kernel_browser_host.clone();
        let user = self.provider_account_authority_owner_user_id(owner);
        let told = tokio::task::spawn_blocking(move || host.sound(&user, &params))
            .await
            .unwrap_or_else(|error| Err(error.to_string()));
        match told {
            Ok(told) => Some(
                serde_json::from_value(told?).unwrap_or_else(|_| HostSound::failed("cannot_play")),
            ),
            Err(reason) if controller_failure_code(&reason) == Some("sound_file_missing") => {
                Some(HostSound::failed("file_missing"))
            }
            Err(reason) => {
                crate::logging::warn_with_fields(
                    "apps.sound",
                    "the machine's browser could not play",
                    json!({ "reason": reason }),
                );
                Some(HostSound::failed("browser_stopped"))
            }
        }
    }

    async fn set_sound_volume(&self, owner: &str, run: u64) {
        let _turn = self.app_sounds().turn().await;
        let Some(volume) = self.app_sounds().volume_of(owner, run) else {
            return;
        };
        self.tell_sound_host(owner, run, json!({ "action": "volume", "volume": volume }))
            .await;
    }

    async fn tell_sound_host(&self, owner: &str, run: u64, mut params: Value) {
        params["run"] = run.into();
        let told = self.ask_sound_host(owner, params).await;
        if told.state == SoundState::Failed {
            crate::logging::info_with_fields(
                "apps.sound",
                "the browser host did not take a sound command",
                json!({ "reason": told.reason }),
            );
        }
    }
}
