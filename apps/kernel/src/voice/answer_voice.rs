//! Who says an answer on the locked phone. A chosen cloud voice can fail there: the Vault is locked, there is no
//! internet, the account has no credit. Nobody can repair that on a locked phone, so its own voice speaks at once.
use super::*;

/// How long a cloud voice has until the first sound of an answer. Somebody stands there and waits.
const FIRST_SOUND: Duration = Duration::from_secs(2);
/// The same for a later sentence, while an earlier one is still heard, and for the rest of a sentence that has begun.
const LATER_SOUND: Duration = Duration::from_secs(8);

const TOO_SLOW: &str = "voice_too_slow";

/// The voice of one answer: the chosen service, and from its first failure on the phone's own voice.
#[derive(Default)]
pub(crate) struct AnswerVoice {
    began: bool,
    /// When true, skip cloud TTS immediately (the phone is already known to be offline) without
    /// posting a cloud-voice failure notice to the Room.
    local_only: bool,
    /// Why the chosen service does not speak.
    failed: Option<String>,
    /// Why the phone's own voice does not speak either.
    silent: Option<String>,
}

impl AnswerVoice {
    #[cfg(any(test, all(target_os = "linux", not(chariox_device_unsupported))))]
    pub(crate) fn local_only() -> Self {
        Self {
            local_only: true,
            ..Self::default()
        }
    }

    pub(crate) async fn say(
        &mut self,
        service: &Arc<VoiceService>,
        owner: &str,
        sentence: &str,
        vault: UserCredentialVaultConfig,
    ) -> Result<UtteranceReady, DaemonError> {
        let chosen = service.selected_service();
        if !self.local_only && chosen != VoiceProvider::Local && self.failed.is_none() {
            let wait = if self.began { LATER_SOUND } else { FIRST_SOUND };
            let said = chosen_voice(service, owner, sentence, vault, chosen, wait).await;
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
            .synthesize(
                owner,
                sentence,
                true,
                None,
                VoiceProvider::Local,
                Speaks::InPlaceOfChosen,
            )
            .await;
        if let Err(error) = &own {
            self.silent = Some(code(error).to_owned());
        }
        own
    }

    /// Title and text for the Room when the chosen voice did not speak. Each reason is told once, until that voice
    /// speaks again.
    pub(crate) fn notice(&self, service: &VoiceService) -> Option<(String, String)> {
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
        let reason = worded(match failed.as_str() {
            "voice_vault_locked" => "vault_locked",
            "voice_network" => "network",
            TOO_SLOW => "slow",
            "voice_quota" => "quota",
            "voice_no_key" | "voice_bad_key" => "key",
            _ => "other",
        })?;
        Some(match self.silent.as_deref() {
            None => (worded("own_title")?.to_owned(), reason.to_owned()),
            Some(why) => {
                let own = worded(if why == "voice_model_missing" {
                    "own_missing"
                } else {
                    "own_failed"
                })?;
                (worded("none_title")?.to_owned(), format!("{reason} {own}"))
            }
        })
    }
}

/// The registered words of the notice.
fn worded(part: &str) -> Option<&'static str> {
    crate::session::runtime_card_copy(
        "notify_person_notice_origin_agent",
        &format!("locked_voice_{part}"),
    )
}

/// The chosen voice, as long as nothing better can speak. Only when the phone's own voice is ready, that one is not
/// waited for longer than `wait` until its first sound.
async fn chosen_voice(
    service: &Arc<VoiceService>,
    owner: &str,
    sentence: &str,
    vault: UserCredentialVaultConfig,
    chosen: VoiceProvider,
    wait: Duration,
) -> Result<UtteranceReady, DaemonError> {
    let (tell, first_sound) = tokio::sync::oneshot::channel();
    let speaks = service.synthesize(
        owner,
        sentence,
        true,
        Some(vault),
        chosen,
        Speaks::Chosen(Some(tell)),
    );
    if !service.local_model_ready(owner) {
        return speaks.await;
    }
    let mut speaks = std::pin::pin!(speaks);
    let too_slow = |_| {
        Err(refuse(
            TOO_SLOW,
            "The voice service took too long to answer.",
            true,
        ))
    };
    let begins = async {
        tokio::select! {
            said = &mut speaks => Some(said),
            Ok(()) = first_sound => None,
        }
    };
    match tokio::time::timeout(wait, begins).await {
        Ok(Some(said)) => said,
        Ok(None) => tokio::time::timeout(LATER_SOUND, speaks)
            .await
            .unwrap_or_else(too_slow),
        Err(late) => too_slow(late),
    }
}

fn code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code,
        _ => "",
    }
}
