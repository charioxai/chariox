// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Which of the sound service's outputs counts during a call (row 2267). In call mode the service has the ear and the
//! loudspeaker side by side and plays everything on its default output: the agent's voice for the person, the sound of a
//! message, music. The bridge that moves a call says where the call is, and the default output follows.
//!
//! The call itself does not pass through the service, so nobody waits here: one thread does the work, the last word counts,
//! and it is tried again while the service does not answer. After the call the person's own choice of output is as it was.

use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::speaker_profile::SpeakerProfileSwitcher;
use crate::error::DaemonError;

const FIRST_RETRY: Duration = Duration::from_millis(200);
const LAST_RETRY: Duration = Duration::from_millis(3_200);
/// After the call the service gets this long to take the person's choice back.
const GIVE_BACK_LIMIT: Duration = Duration::from_secs(60);
/// Where the service keeps the output a person chose. Without an entry it chooses by itself, a headset before the phone.
const CHOICE: &str = "default.configured.audio.sink";
/// The two outputs of the call's sound profile carry this in their names.
const CALL_SINK: &str = ".Voice_Call__";

#[derive(Default)]
struct State {
    /// The call is on the loudspeaker, at the ear, or there is none.
    speaker: Option<bool>,
    /// Counts what the bridge said, so that the thread sees a new word while it works.
    said: u64,
    /// What the person had chosen before the call (`Some(None)`: nothing).
    before: Option<Option<String>>,
    working: bool,
}

struct Shared {
    service: SpeakerProfileSwitcher,
    pw_metadata: String,
    state: Mutex<State>,
    news: Condvar,
}

/// The sound service's default output during calls.
pub(super) struct CallOutput {
    shared: Arc<Shared>,
}

impl CallOutput {
    pub(super) fn new(pactl: impl Into<String>, pw_metadata: impl Into<String>) -> Self {
        Self {
            shared: Arc::new(Shared {
                service: SpeakerProfileSwitcher::new(pactl),
                pw_metadata: pw_metadata.into(),
                state: Mutex::default(),
                news: Condvar::new(),
            }),
        }
    }

    /// The call is on the loudspeaker or at the ear now.
    pub(super) fn follow(&self, speaker: bool) {
        self.say(Some(speaker));
    }

    /// The call is over.
    pub(super) fn rest(&self) {
        self.say(None);
    }

    fn say(&self, speaker: Option<bool>) {
        let mut state = self.shared.lock();
        if speaker.is_none() && !state.working {
            return;
        }
        state.speaker = speaker;
        state.said += 1;
        self.shared.news.notify_all();
        if !std::mem::replace(&mut state.working, true) {
            let shared = Arc::clone(&self.shared);
            std::thread::spawn(move || shared.work());
        }
    }
}

impl Drop for CallOutput {
    fn drop(&mut self) {
        self.rest();
        // The thread works in the test's directory, which is removed next.
        #[cfg(test)]
        {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.shared.lock().working && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn work(&self) {
        let (mut heard, mut since, mut retry) = (0, Instant::now(), FIRST_RETRY);
        loop {
            let speaker = {
                let state = self.lock();
                if state.said != heard {
                    (heard, since, retry) = (state.said, Instant::now(), FIRST_RETRY);
                }
                state.speaker
            };
            let done = match speaker {
                Some(speaker) => self.place(speaker),
                None => self.give_back(),
            };
            let mut state = self.lock();
            if state.said != heard {
                continue;
            }
            let given_up = speaker.is_none() && since.elapsed() >= GIVE_BACK_LIMIT;
            if let Err(error) = &done {
                // Right after a switch of the sound profile the service needs a moment: only the second miss is news.
                if retry == FIRST_RETRY * 2 || given_up {
                    crate::logging::warn_with_fields(
                        "calls.audio",
                        "the phone's sound service does not follow the call",
                        serde_json::json!({ "loudspeaker": speaker, "given_up": given_up, "error": error.to_string() }),
                    );
                }
            }
            if speaker.is_none() && (done.is_ok() || given_up) {
                state.before = None;
                state.working = false;
                return;
            }
            if done.is_ok() {
                while state.said == heard {
                    state = self
                        .news
                        .wait(state)
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                }
            } else {
                drop(self.news.wait_timeout(state, retry));
                retry = (retry * 2).min(LAST_RETRY);
            }
        }
    }

    fn place(&self, speaker: bool) -> Result<(), DaemonError> {
        if self.lock().before.is_none() {
            // An output of a call can only be left over from one in which the kernel ended.
            let before = self.choice()?.filter(|sink| !sink.contains(CALL_SINK));
            self.lock().before = Some(before);
        }
        self.service.set_call_sink(speaker)
    }

    fn give_back(&self) -> Result<(), DaemonError> {
        let Some(before) = self.lock().before.clone() else {
            return Ok(());
        };
        // An output the person chose during the call stays.
        if self.choice()?.is_some_and(|sink| !sink.contains(CALL_SINK)) {
            return Ok(());
        }
        match before {
            Some(sink) => {
                let value = serde_json::json!({ "name": sink }).to_string();
                self.metadata(&["0", CHOICE, &value, "Spa:String:JSON"])
            }
            None => self.metadata(&["-d", "0", CHOICE]),
        }
        .map(drop)
    }

    fn choice(&self) -> Result<Option<String>, DaemonError> {
        Ok(parse_choice(&self.metadata(&["0", CHOICE])?))
    }

    fn metadata(&self, args: &[&str]) -> Result<String, DaemonError> {
        super::speaker_profile::run_sound_tool(
            &self.pw_metadata,
            &[&["-n", "default"][..], args].concat(),
            "the chosen output",
            "calls_audio_output_refused",
        )
    }
}

/// `update: id:0 key:'default.configured.audio.sink' value:'{"name":"..."}' type:'Spa:String:JSON'`
fn parse_choice(output: &str) -> Option<String> {
    let entry = output.split_once(&format!("key:'{CHOICE}' value:'"))?.1;
    let value: serde_json::Value = serde_json::from_str(entry.split_once("' type:'")?.0).ok()?;
    Some(value.get("name")?.as_str()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::parse_choice;

    #[test]
    fn the_chosen_output_is_read_as_pw_metadata_prints_it() {
        let line =
            "Found \"default\" metadata 33\nupdate: id:0 key:'default.configured.audio.sink' \
                    value:'{ \"name\": \"bluez_output.AA_BB.1\" }' type:'Spa:String:JSON'\n";
        assert_eq!(parse_choice(line).as_deref(), Some("bluez_output.AA_BB.1"));
        assert_eq!(parse_choice("Found \"default\" metadata 33\n"), None);
    }
}
