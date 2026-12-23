//! What a Bluetooth pairing asks the person (row 1079). The kernel's own BlueZ agent asks while
//! BlueZ pairs a device; the runtime shows each question as one card on every client of the
//! owner and answers it with the first answer.
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// How long the person has to answer one pairing question.
pub(crate) const PAIRING_ANSWER_WAIT: std::time::Duration =
    crate::local::BLUETOOTH_PAIR_ANSWER_WAIT;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PairingAsk {
    /// Whether to pair at all: an agent asked to pair the device and nobody has said yes yet.
    Pair,
    /// Both the device and this machine show this code.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    Compare(String),
    /// The person types this code on the device.
    #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
    TypeOnDevice(String),
    /// The person types the code the device shows.
    EnterCode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PairingQuestion {
    /// The device's name as the Bluetooth panel shows it.
    pub device: String,
    pub ask: PairingAsk,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PairingAnswer {
    /// Pair; with the code the person typed when the question asked for one.
    Pair(Option<String>),
    /// Do not pair: the person said no.
    DoNotPair,
    /// Nobody answered in time.
    Unanswered,
}

pub(crate) type PairingAnswerFuture = Pin<Box<dyn Future<Output = PairingAnswer> + Send>>;

/// Asks the person one pairing question. Dropping the future withdraws the question.
pub(crate) type PairingAsker = Arc<dyn Fn(PairingQuestion) -> PairingAnswerFuture + Send + Sync>;
