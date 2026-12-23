//! Who says an answer on the locked phone. A chosen cloud voice can fail there: the Vault is locked, there is no
//! internet, the account has no credit. Nobody can repair that on a locked phone, so its own voice speaks at once.
use super::*;

/// How long a cloud voice has for the first sentence of an answer. Somebody stands there and waits.
const FIRST_SENTENCE: Duration = Duration::from_secs(2);
/// The same for a later sentence, while an earlier one is still heard.
const LATER_SENTENCE: Duration = Duration::from_secs(8);

/// The voice of one answer: the chosen service, and from its first failure on the phone's own voice.
#[derive(Default)]
pub(crate) struct AnswerVoice {
    began: bool,
    /// Why the chosen service does not speak.
    failed: Option<String>,
    /// Why the phone's own voice does not speak either.
    silent: Option<String>,
}

impl AnswerVoice {
    pub(crate) async fn say(
        &mut self,
        service: &Arc<VoiceService>,
        owner: &str,
        sentence: &str,
        vault: UserCredentialVaultConfig,
    ) -> Result<UtteranceReady, DaemonError> {
        let chosen = service.selected_service();
        if chosen != VoiceProvider::Local && self.failed.is_none() {
            let wait = if self.began {
                LATER_SENTENCE
            } else {
                FIRST_SENTENCE
            };
            let speaks =
                service.speak_text_with_provider(owner, sentence, true, Some(vault), chosen);
            let said = tokio::time::timeout(wait, speaks)
                .await
                .unwrap_or_else(|_| {
                    Err(refuse(
                        "voice_network",
                        "The voice service did not answer in time.",
                        true,
                    ))
                });
            match said {
                Ok(ready) => {
                    self.began = true;
                    service.lock().own_voice_told = None;
                    return Ok(ready);
                }
                Err(error) if code(&error) == "voice_cancelled" => return Err(error),
                Err(error) => self.failed = Some(code(&error).to_owned()),
            }
        }
        let own = service
            .synthesize(owner, sentence, true, None, VoiceProvider::Local, true)
            .await;
        if let Err(error) = &own {
            self.silent = Some(code(error).to_owned());
        }
        own
    }

    /// Title and text for the Room when the chosen voice did not speak. Each reason is told once, until that voice
    /// speaks again.
    pub(crate) fn notice(&self, service: &VoiceService) -> Option<(&'static str, String)> {
        let failed = self.failed.as_ref()?;
        if service
            .lock()
            .own_voice_told
            .replace(failed.clone())
            .as_ref()
            == Some(failed)
        {
            return None;
        }
        let reason = match failed.as_str() {
            "voice_vault_locked" => "The Vault is locked, so your chosen voice could not be used. Unlock the Vault to hear it again.",
            "voice_network" => "Your voice service could not be reached. Check the internet connection.",
            "voice_quota" => "Your voice service has no credit left, or its limit is reached. Check your account there.",
            "voice_no_key" | "voice_bad_key" => "Your voice service has no working API key. Save one in Settings → Voice.",
            _ => "Your voice service gave no sound. Check it in Settings → Voice.",
        };
        Some(match self.silent.as_deref() {
            None => ("The locked phone answered with its own voice", reason.to_owned()),
            Some("voice_model_missing") => (
                "The locked phone could only show its answer",
                format!("{reason} The phone's own voice is not downloaded. Download it in Settings → Voice."),
            ),
            Some(_) => (
                "The locked phone could only show its answer",
                format!("{reason} The phone's own voice did not work either."),
            ),
        })
    }
}

fn code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code,
        _ => "",
    }
}
