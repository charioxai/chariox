//! Battery saving of a machine with a battery: whether it is on, when it ends by itself and
//! when the person is asked about it. The mode belongs to the machine, so it outlives a restart
//! of the kernel, and a page follows the mode of the device it is shown on. Heat never changes it.
use super::{log_warn, BatteryQuestion, DaemonError, DeviceArea, DeviceServices, Followed};
use crate::local::BatteryState;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tokio::fs;

/// At this charge and below, a battery that discharges makes the kernel ask.
pub(super) const ASK_AT: u8 = 20;
/// Above `ASK_AT` without a charger the gauge may only have wavered. From here on the battery
/// was charged while nobody looked, as with the machine switched off.
pub(super) const CHARGED_UNSEEN_AT: u8 = 25;
/// A battery that charges to this level ends the mode.
pub(super) const ENOUGH_AT: u8 = 80;

const SETTING: &str = "battery-saving.json";

/// The charge as the rules see it. Each value has held for a while before it is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Charge {
    /// At `ASK_AT` or below, and discharging.
    pub(super) short: bool,
    /// On a charger, whether it charges or is full.
    pub(super) plugged: bool,
    /// Charged above `ASK_AT`: the next time it runs short is a new one.
    pub(super) recharged: bool,
    /// On a charger at `ENOUGH_AT` or above.
    pub(super) enough: bool,
    /// Below `ENOUGH_AT`.
    pub(super) below_enough: bool,
}

impl Charge {
    pub(super) fn of(percent: u8, state: BatteryState) -> Self {
        let plugged = matches!(
            state,
            BatteryState::Charging | BatteryState::NotCharging | BatteryState::Full
        );
        Self {
            short: percent <= ASK_AT && state == BatteryState::Discharging,
            plugged,
            recharged: percent > ASK_AT && (plugged || percent >= CHARGED_UNSEEN_AT),
            enough: percent >= ENOUGH_AT && plugged,
            below_enough: percent < ENOUGH_AT,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    on: bool,
    /// Turned on by hand at `ENOUGH_AT` or above: it stays until the next charge passes that
    /// level from below.
    kept: bool,
    /// The person was asked, or had the mode on, since the battery was last charged.
    asked: bool,
    /// The question waits for an answer; the charge in percent when it was asked.
    question: Option<u8>,
}

impl Saved {
    fn charge(&mut self, charge: Charge, percent: u8) {
        if charge.below_enough {
            self.kept = false;
        }
        if charge.recharged {
            self.asked = false;
        }
        if self.on && charge.enough && !self.kept {
            self.on = false;
        }
        if self.on || charge.plugged || charge.recharged {
            self.question = None;
        } else if charge.short && !self.asked {
            self.question = Some(percent);
        }
        self.asked |= charge.short;
    }

    fn set(&mut self, on: bool, percent: u8) {
        if self.on == on {
            return;
        }
        self.on = on;
        self.kept = on && percent >= ENOUGH_AT;
        if on {
            self.question = None;
        }
    }
}

pub(super) struct BatterySaving {
    changing: tokio::sync::Mutex<()>,
    /// `None` until the battery was read once.
    question: tokio::sync::watch::Sender<Option<BatteryQuestion>>,
}

impl Default for BatterySaving {
    fn default() -> Self {
        Self {
            changing: tokio::sync::Mutex::new(()),
            question: tokio::sync::watch::Sender::new(None),
        }
    }
}

impl DeviceServices {
    /// Whether the person is being asked to turn battery saving on; `None` until that is known.
    pub(crate) fn battery_question(&self) -> tokio::sync::watch::Receiver<Option<BatteryQuestion>> {
        self.battery_saving.question.subscribe()
    }

    #[cfg(test)]
    pub(crate) fn ask_battery_saving(&self, percent: Option<u8>) {
        self.battery_saving
            .question
            .send_replace(Some(percent.into()));
    }

    /// An unreadable setting is logged by `setting` and counts as off; the next change replaces it.
    pub(super) async fn battery_saving_on(&self) -> bool {
        self.setting::<Saved>(SETTING).await.unwrap_or_default().on
    }

    pub(super) async fn set_battery_saving(
        &self,
        on: bool,
        percent: u8,
    ) -> Result<(), DaemonError> {
        self.change_battery_saving(|saved| saved.set(on, percent))
            .await
    }

    /// Applies the rules to a charge the watcher found. A failed save is logged and the rules
    /// apply again with the next charge.
    pub(super) async fn battery_charge(&self, charge: Charge, percent: u8) {
        let _ = self
            .change_battery_saving(|saved| saved.charge(charge, percent))
            .await;
    }

    async fn change_battery_saving(
        &self,
        change: impl FnOnce(&mut Saved),
    ) -> Result<(), DaemonError> {
        let _changing = self.battery_saving.changing.lock().await;
        let before = self.setting::<Saved>(SETTING).await.unwrap_or_default();
        let mut saved = before;
        change(&mut saved);
        if saved != before {
            self.save_setting(SETTING, &saved).await?;
        }
        if let Some(file) = &self.environment.battery_mode_path {
            tell_system_services(file, saved.on).await;
        }
        self.battery_saving.question.send_if_modified(|asks| {
            asks.replace(saved.question.into()) != Some(saved.question.into())
        });
        if saved.on != before.on {
            self.panels.tell(Followed::Area(DeviceArea::Power));
        }
        Ok(())
    }
}

/// Writes `normal` or `saving` to the file the machine's own services read, such as the one that
/// raises the processor's clock at a touch. The device pack makes its directory; a machine
/// without one has nobody to tell.
async fn tell_system_services(file: &Path, on: bool) {
    let mode = if on { "saving\n" } else { "normal\n" };
    if fs::read(file)
        .await
        .is_ok_and(|told| told == mode.as_bytes())
    {
        return;
    }
    let temp = file.with_extension("tmp");
    let written = async {
        fs::write(&temp, mode).await?;
        fs::rename(&temp, file).await
    };
    match written.await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => log_warn(
            "could not tell the system services the battery mode",
            serde_json::json!({"error": error.to_string()}),
        ),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The charge as the watcher tells it once `percent` has held.
    fn at(percent: u8, plugged: bool) -> Charge {
        let state = if plugged {
            BatteryState::Charging
        } else {
            BatteryState::Discharging
        };
        Charge::of(percent, state)
    }

    fn after(saved: &mut Saved, percent: u8, plugged: bool) -> (bool, bool) {
        saved.charge(at(percent, plugged), percent);
        (saved.on, saved.question.is_some())
    }

    #[test]
    fn it_asks_once_at_twenty_percent_and_again_only_after_a_charge_above_it() {
        let mut saved = Saved::default();
        assert_eq!(after(&mut saved, 21, false), (false, false));
        assert_eq!(after(&mut saved, 20, false), (false, true));
        assert_eq!(after(&mut saved, 12, false), (false, true));
        // The gauge wavers: the question stays.
        assert_eq!(after(&mut saved, 21, false), (false, true));
        // A charger takes the question away, and a short charge does not bring it back.
        assert_eq!(after(&mut saved, 12, true), (false, false));
        assert_eq!(after(&mut saved, 19, false), (false, false));
        // The gauge wavers without a charger.
        assert_eq!(after(&mut saved, 21, false), (false, false));
        assert_eq!(after(&mut saved, 20, false), (false, false));
        // Charged above it.
        assert_eq!(after(&mut saved, 21, true), (false, false));
        assert_eq!(after(&mut saved, 20, false), (false, true));
        // Charged while the machine was off.
        assert_eq!(after(&mut saved, 60, false), (false, false));
        assert_eq!(after(&mut saved, 20, false), (false, true));
    }

    #[test]
    fn a_battery_that_is_short_on_the_charger_is_not_asked_about() {
        assert_eq!(after(&mut Saved::default(), 5, true), (false, false));
    }

    #[test]
    fn it_ends_at_eighty_percent_on_the_charger_however_it_was_turned_on() {
        for turned_on_at in [15, 60] {
            let mut saved = Saved::default();
            saved.set(true, turned_on_at);
            assert_eq!(after(&mut saved, 79, true), (true, false));
            assert_eq!(after(&mut saved, 80, true), (false, false));
        }
        let mut unplugged = Saved::default();
        unplugged.set(true, 60);
        assert_eq!(after(&mut unplugged, 85, false), (true, false));
    }

    #[test]
    fn turned_on_by_hand_above_eighty_it_stays_until_the_next_charge_passes_eighty() {
        let mut saved = Saved::default();
        saved.set(true, 90);
        assert_eq!(after(&mut saved, 95, true), (true, false));
        assert_eq!(after(&mut saved, 80, true), (true, false));
        assert_eq!(after(&mut saved, 79, false), (true, false));
        assert_eq!(after(&mut saved, 80, true), (false, false));
    }

    #[test]
    fn a_person_who_has_it_on_or_turns_it_off_when_short_is_not_asked() {
        let mut saved = Saved::default();
        saved.set(true, 40);
        assert_eq!(after(&mut saved, 20, false), (true, false));
        saved.set(false, 18);
        assert_eq!(after(&mut saved, 17, false), (false, false));
        assert_eq!(after(&mut saved, 17, true), (false, false));
        assert_eq!(after(&mut saved, 17, false), (false, false));
    }

    #[test]
    fn turning_it_on_answers_the_question() {
        let mut saved = Saved::default();
        assert_eq!(after(&mut saved, 20, false), (false, true));
        saved.set(true, 20);
        assert_eq!((saved.on, saved.question), (true, None));
    }
}
