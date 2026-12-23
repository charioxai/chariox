//! The phone image's modem guard (`/sys/kernel/chariox_modem_guard`). When the modem's program
//! crashes twice and the phone may not restart by itself, the guard leaves the modem off: its
//! `state` file says `dead`, and calls, texts and Wi-Fi stay away until the phone restarts.
//! ModemManager keeps running then, so only this file tells that from a modem coming back.
use super::{display, log_warn, Tell};
use std::path::Path;
use std::time::Duration;

/// Why the modem is absent. The phone shell looks for these words (`use-phone-status.ts`).
pub(super) const STOPPED: &str = "Calls and Wi-Fi stopped. Restart your phone.";

/// The guard waits for the modem's driver, which can come up after this kernel.
const APPEARS_WITHIN: u32 = 10;
const LOOK_AGAIN: Duration = Duration::from_secs(30);

pub(super) fn stopped(state: &Path) -> bool {
    std::fs::read_to_string(state).is_ok_and(|state| state.trim() == "dead")
}

/// Says each change of the guard's state, which the guard announces on its file. Never ends: a
/// machine without a guard has nothing more to say.
pub(super) async fn follow(state: &Path, tell: &Tell) {
    let mut looks = 0;
    while !state.exists() && looks < APPEARS_WITHIN {
        looks += 1;
        tokio::time::sleep(LOOK_AGAIN).await;
    }
    let _watching = state.exists().then(|| {
        let watching = display::watch_files(state, tell);
        match &watching {
            // It may have changed while the watch was being set up.
            Ok(_) if stopped(state) => tell.changed(),
            Ok(_) => {}
            Err(error) => log_warn(
                "the modem guard's state cannot be followed",
                serde_json::json!({ "error": error.to_string() }),
            ),
        }
        watching
    });
    std::future::pending::<()>().await;
}
