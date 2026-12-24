//! Row 1965: the person reads in their inbox which voice a call had when it is not the one they expect: the live voice
//! could not start, stopped during the call or was not used, each with the true reason, and once that a saved key made
//! `auto` use it. Each call tells this at most once.
use super::KernelRuntimeState;
use crate::local::{CallSnapshot, CallState, CallVoiceMode};
use crate::runtime::person_inbox::PersonNotice;

/// How a call came to the phone's own voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fallback {
    CouldNotStart,
    StoppedDuringTheCall,
    /// Not tried: the Vault is locked or the key is missing.
    NotUsed,
}

impl KernelRuntimeState {
    /// Tells the person what is new about the voice of this call. Called when the agent is briefed and on every look
    /// of the call's watchdog, so a voice that stops later is told as well.
    pub(super) fn tell_the_person_about_the_voice(&self, call_id: &str) {
        let calls = &self.owned.calls;
        let (Some(conversation), Some(call), Some(binding)) = (
            calls.conversation(call_id),
            calls.open_call(call_id),
            calls.agent_binding(call_id),
        ) else {
            return;
        };
        // While the phone still dials nobody has heard a voice, and maybe nobody will.
        if call.state != CallState::Active {
            return;
        }
        let owner = binding.owner_id.as_str();
        // With no service chosen, `auto` decided; with one chosen the person knows.
        let chosen = binding.live_voice.provider.is_some();
        if conversation.is_live() {
            let service = call
                .audit
                .voice_services
                .first()
                .filter(|_| call.audit.voice_mode == CallVoiceMode::Duplex);
            let Some(service) = service.filter(|_| conversation.claim_live_voice_use()) else {
                return;
            };
            match self.owned.voice.note_live_voice_used(owner, service) {
                Ok(first) if first && !chosen => {
                    self.send_voice_notice(&binding, &call, first_use_notice(service));
                }
                Ok(_) => {}
                Err(error) => crate::logging::warn_with_fields(
                    "calls.notice",
                    "the first use of the live voice was not stored",
                    serde_json::json!({ "call_id": call_id, "error": error.to_string() }),
                ),
            }
            return;
        }
        let failure = conversation.live_voice_failure();
        let how = match (&failure, conversation.live_voice_stopped()) {
            (_, true) => Fallback::StoppedDuringTheCall,
            (Some(_), false) => Fallback::CouldNotStart,
            (None, false) => Fallback::NotUsed,
        };
        let Some(reason) = failure.or_else(|| call.audit.voice_fallback.clone()) else {
            return;
        };
        // Somebody who never set up a live voice misses nothing, so no call tells them.
        if how == Fallback::NotUsed && !chosen && !self.owned.voice.live_voice_was_used(owner) {
            return;
        }
        if conversation.claim_voice_fallback_notice() {
            let who = super::calls_runtime::call_peer_label(&call);
            self.send_voice_notice(&binding, &call, fallback_notice(&who, how, &reason));
        }
    }

    fn send_voice_notice(
        &self,
        binding: &crate::calls::AgentBinding,
        call: &CallSnapshot,
        notice: PersonNotice,
    ) {
        let sent = self
            .owned
            .session_store
            .get_session(&binding.session_id)
            .and_then(|session| {
                crate::runtime::person_inbox::notify_person(
                    self,
                    &session,
                    &binding.agent_id,
                    &binding.owner_id,
                    notice,
                )
            });
        if let Err(error) = sent {
            crate::logging::warn_with_fields(
                "calls.notice",
                "the notice about the call's voice was not stored",
                serde_json::json!({ "call_id": call.call_id, "error": error.to_string() }),
            );
        }
    }
}

/// The words, from the registered copy of the card type these notices carry (`docs/runtime-card-types.json`).
fn words(key: &str, values: &[(&str, &str)]) -> String {
    super::calls_runtime::card_copy("notify_person_notice_origin_agent", key, values)
}

fn notice(title: String, body: String) -> PersonNotice {
    PersonNotice {
        title,
        body: Some(body),
        link: None,
        priority: Default::default(),
    }
}

fn first_use_notice(service: &str) -> PersonNotice {
    notice(
        words("live_voice_first_use_title", &[("service", service)]),
        words("live_voice_first_use_body", &[]),
    )
}

fn fallback_notice(who: &str, how: Fallback, reason: &str) -> PersonNotice {
    let (title, body) = match how {
        Fallback::CouldNotStart => ("live_voice_not_started_title", with_settings_hint(reason)),
        Fallback::StoppedDuringTheCall => ("live_voice_stopped_title", with_settings_hint(reason)),
        // The reason says what to do itself; for a locked Vault that is not in the voice settings.
        Fallback::NotUsed => (
            "live_voice_not_used_title",
            words("live_voice_not_used_body", &[("reason", reason.trim())]),
        ),
    };
    notice(words(title, &[("name", who)]), body)
}

fn with_settings_hint(failure: &str) -> String {
    let trimmed = failure.trim();
    if trimmed.is_empty() {
        return words("live_voice_failed_without_reason_body", &[]);
    }
    if trimmed.contains("Settings → Voice") || trimmed.contains("Settings -> Voice") {
        return trimmed.to_owned();
    }
    let stop = if trimmed.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    words(
        "live_voice_failed_body",
        &[("reason", &format!("{trimmed}{stop}"))],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row1364_live_voice_failure_notice_preserves_reason_and_points_to_voice_settings() {
        let connection_failure = "Live voice was unavailable: Could not connect to live voice. Check your connection and API key. The phone's voice was used.";
        assert_eq!(
            with_settings_hint(connection_failure),
            "Live voice was unavailable: Could not connect to live voice. Check your connection and API key. The phone's voice was used. Fix in Settings → Voice."
        );
        let already_points = "Live voice was unavailable: Save your OpenAI API key in Settings → Voice to use its live voice. The phone's voice was used.";
        assert_eq!(with_settings_hint(already_points), already_points);
    }

    #[test]
    fn row_1965_each_way_to_the_phones_voice_has_its_own_words_and_the_true_reason() {
        let stopped = fallback_notice(
            "Anna",
            Fallback::StoppedDuringTheCall,
            "Live voice stopped, so the phone's voice took over.",
        );
        assert_eq!(stopped.title, "Call with Anna: live voice stopped");
        assert_eq!(
            stopped.body.as_deref(),
            Some("Live voice stopped, so the phone's voice took over. Fix in Settings → Voice.")
        );
        let locked = fallback_notice(
            "Anna",
            Fallback::NotUsed,
            "Unlock this phone's Vault to use live voice on calls.",
        );
        assert_eq!(locked.title, "Call with Anna: live voice wasn't used");
        assert_eq!(
            locked.body.as_deref(),
            Some(
                "Unlock this phone's Vault to use live voice on calls. The phone's voice was used."
            ),
            "a locked Vault is not fixed in the voice settings"
        );
    }

    #[test]
    fn row_1965_a_failure_without_a_reason_or_a_full_stop_still_reads_well() {
        for (reason, body) in [
            (" ", "Live voice was unavailable, so the phone's voice was used. Fix in Settings → Voice."),
            ("The key was refused", "The key was refused. Fix in Settings → Voice."),
        ] {
            assert_eq!(with_settings_hint(reason), body);
        }
        let first = first_use_notice("OpenAI live voice");
        assert_eq!(first.title, "Calls now use OpenAI live voice");
        assert_eq!(first.body.as_deref(), Some("Your saved API key is used for it, and the service may charge you for each call. Change this in Settings → Voice."));
    }
}
