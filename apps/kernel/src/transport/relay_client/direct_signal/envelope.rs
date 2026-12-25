// SPDX-License-Identifier: AGPL-3.0-only

//! Each exchange carries one sealed SDP offer and one answer. A different
//! purpose in each direction keeps these separate from runtime RPC messages.
use super::IcePhase;
use std::collections::HashMap;
use std::sync::Mutex;

use chariox_relay::protocol::EncryptedRelayPayload;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

use crate::config::DaemonConfig;
use crate::transport::relay_crypto;
use crate::transport::relay_peer::{RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION};

pub(super) const MAX_BYTES: usize = 16 * 1024;
const OFFER: &[u8] = b"direct-signal-offer-v1";
const ANSWER: &[u8] = b"direct-signal-answer-v1";
const LIFETIME_MS: u64 = 10_000;
// A slow sender already spends part of its lifetime in transit. A fast
// sender may appear to have issued the offer this far in the future.
const MAX_CLOCK_SKEW_MS: u64 = 5_000;
const MAX_RECENT: usize = 512;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Offer {
    version: u32,
    pub sender_id: String,
    target_id: String,
    pub sdp: String,
    pub(super) ice: IcePhase,
    nonce: [u8; 16],
    expires_at_ms: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    nonce: [u8; 16],
    response: RelayPeerResponse,
}

fn seal(
    config: &DaemonConfig,
    recipient: &str,
    purpose: &[u8],
    message: &impl Serialize,
) -> Option<Vec<u8>> {
    let sealed = relay_crypto::encrypt_payload_for_peer_bound(
        &config.relay_private_key,
        recipient,
        purpose,
        b"",
        &serde_json::to_vec(message).ok()?,
    )
    .ok()?;
    let bytes = serde_json::to_vec(&sealed).ok()?;
    (bytes.len() <= MAX_BYTES).then_some(bytes)
}

fn open<T: DeserializeOwned>(
    config: &DaemonConfig,
    purpose: &[u8],
    bytes: &[u8],
) -> Option<(T, String)> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let sealed: EncryptedRelayPayload = serde_json::from_slice(bytes).ok()?;
    let payload = relay_crypto::decrypt_payload_for_private_key_bound(
        &config.relay_private_key,
        &sealed,
        purpose,
        b"",
    )
    .ok()?;
    Some((
        serde_json::from_slice(&payload.plaintext).ok()?,
        payload.sender_public_key,
    ))
}

impl Offer {
    pub(super) fn new(
        config: &DaemonConfig,
        target: &str,
        sdp: &str,
        ice: IcePhase,
        now: u64,
    ) -> Self {
        Self {
            version: RELAY_PEER_PROTOCOL_VERSION,
            sender_id: config.daemon_id.clone(),
            target_id: target.to_owned(),
            sdp: sdp.to_owned(),
            ice,
            nonce: rand::random(),
            expires_at_ms: now.saturating_add(LIFETIME_MS),
        }
    }

    pub(super) fn seal(&self, config: &DaemonConfig, recipient: &str) -> Option<Vec<u8>> {
        seal(config, recipient, OFFER, self)
    }

    pub(super) fn open(config: &DaemonConfig, bytes: &[u8], now: u64) -> Option<(Self, String)> {
        let (offer, key) = open::<Self>(config, OFFER, bytes)?;
        if offer.version != RELAY_PEER_PROTOCOL_VERSION
            || offer.target_id != config.daemon_id
            || offer.sender_id.is_empty()
            || offer.sender_id == config.daemon_id
            || !offer.live_at(now)
        {
            return None;
        }
        Some((offer, key))
    }

    fn live_at(&self, now: u64) -> bool {
        self.expires_at_ms > now
            && self.expires_at_ms <= now.saturating_add(LIFETIME_MS + MAX_CLOCK_SKEW_MS)
    }

    pub(super) fn answer(
        &self,
        config: &DaemonConfig,
        recipient: &str,
        response: RelayPeerResponse,
    ) -> Option<Vec<u8>> {
        seal(
            config,
            recipient,
            ANSWER,
            &Answer {
                nonce: self.nonce,
                response,
            },
        )
    }

    pub(super) fn verify_answer(
        &self,
        config: &DaemonConfig,
        peer: &str,
        bytes: &[u8],
        now: u64,
    ) -> Option<RelayPeerResponse> {
        let (answer, key) = open::<Answer>(config, ANSWER, bytes)?;
        if now >= self.expires_at_ms || peer != key || self.nonce != answer.nonce {
            return None;
        }
        match &answer.response {
            RelayPeerResponse::PeerDirectConnectIssued { kernel_id, .. }
                if kernel_id == &self.target_id =>
            {
                Some(answer.response)
            }
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct RecentOffers(Mutex<HashMap<[u8; 16], u64>>);

impl RecentOffers {
    /// Reserve only after pairing admission. Never evict a live nonce for space.
    pub(super) fn reserve(&self, offer: &Offer, now: u64) -> bool {
        let mut recent = self.0.lock().expect("direct offer history poisoned");
        recent.retain(|_, expiry| *expiry > now);
        if recent.len() >= MAX_RECENT || !offer.live_at(now) || recent.contains_key(&offer.nonce) {
            return false;
        }
        recent.insert(offer.nonce, offer.expires_at_ms);
        true
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_signal_binds_the_answer_to_one_offer_and_pinned_target() {
        let mut a = DaemonConfig::for_tests();
        let mut b = DaemonConfig::for_tests();
        a.daemon_id = "sender".into();
        b.daemon_id = "target".into();
        let offer = Offer::new(&a, "target", "private SDP", IcePhase::Host, 100);
        let mut fields = serde_json::to_value(&offer).unwrap();
        assert_eq!(
            fields["ice"], "host",
            "the paired offer must identify the ICE phase"
        );
        fields.as_object_mut().unwrap().remove("ice");
        assert!(serde_json::from_value::<Offer>(fields).is_err());
        let wire = offer.seal(&a, &b.relay_public_key).unwrap();
        assert!(!String::from_utf8_lossy(&wire).contains("private SDP"));
        let (received, key) = Offer::open(&b, &wire, 101).unwrap();
        assert_eq!(key, a.relay_public_key);
        assert_eq!(received.ice, IcePhase::Host);
        for phase in [IcePhase::Stun, IcePhase::Turn] {
            let retry = Offer::new(&a, "target", "new SDP", phase, 101);
            let sealed = retry.seal(&a, &b.relay_public_key).unwrap();
            let (opened, _) = Offer::open(&b, &sealed, 102).unwrap();
            assert_eq!(opened.ice, phase);
            assert_ne!(opened.nonce, received.nonce);
        }
        let recent = RecentOffers::default();
        assert!(recent.reserve(&received, 101));
        assert!(!recent.reserve(&received, 102));
        assert!(Offer::open(&b, &wire, 100 + LIFETIME_MS).is_none());
        let reply = received
            .answer(
                &b,
                &key,
                RelayPeerResponse::PeerDirectConnectIssued {
                    answer: "accepted".into(),
                    grant: "single-use".into(),
                    kernel_id: "target".into(),
                    endpoint_epoch: "epoch".into(),
                    expires_at_ms: 20_000,
                    expires_in_ms: 19_900,
                },
            )
            .unwrap();
        assert!(offer
            .verify_answer(&a, &b.relay_public_key, &reply, 102)
            .is_some());
        assert!(offer.verify_answer(&a, "wrong", &reply, 102).is_none());
        assert!(Offer::new(&a, "target", "private SDP", IcePhase::Host, 100)
            .verify_answer(&a, &b.relay_public_key, &reply, 102)
            .is_none());
        assert!(Offer::open(&b, &reply, 102).is_none());
        b.daemon_id = "different".into();
        assert!(Offer::open(&b, &wire, 101).is_none());
    }

    #[test]
    fn direct_signal_accepts_clock_skew_without_extending_expired_offers() {
        let mut sender = DaemonConfig::for_tests();
        sender.daemon_id = "sender".into();
        let mut receiver = DaemonConfig::for_tests();
        receiver.daemon_id = "receiver".into();
        let sent = 30_000;
        let offer = Offer::new(&sender, &receiver.daemon_id, "offer", IcePhase::Host, sent);
        let wire = offer.seal(&sender, &receiver.relay_public_key).unwrap();
        let receive = |now| Offer::open(&receiver, &wire, now);
        assert!(receive(sent - 1).is_some());
        assert!(receive(sent - 5_000).is_some());
        assert!(receive(sent - 5_001).is_none());
        assert!(receive(sent + 5_000).is_some());
        assert!(receive(sent + LIFETIME_MS - 1).is_some());
        assert!(receive(sent + LIFETIME_MS).is_none());

        // The faster sender's nonce must stay reserved for the whole time
        // the receiver could accept the same sealed offer.
        let recent = RecentOffers::default();
        let (received, _) = receive(sent - 5_000).unwrap();
        assert!(!recent.reserve(&received, sent - 5_001));
        assert!(recent.reserve(&received, sent - 5_000));
        assert!(!recent.reserve(&received, sent + LIFETIME_MS - 1));
        assert!(!recent.reserve(&received, sent + LIFETIME_MS));
        assert!(recent.0.lock().unwrap().is_empty());
    }

    #[test]
    fn direct_signal_skew_does_not_evict_live_offers_for_space() {
        let sender = DaemonConfig::for_tests();
        let recent = RecentOffers::default();
        for n in 0..MAX_RECENT {
            let mut offer = Offer::new(&sender, "receiver", "offer", IcePhase::Host, 5_000);
            offer.nonce = (n as u128).to_be_bytes();
            assert!(recent.reserve(&offer, 0));
        }
        let mut next = Offer::new(&sender, "receiver", "offer", IcePhase::Host, 15_000);
        next.nonce = [255; 16];
        assert!(!recent.reserve(&next, 14_999));
        assert!(recent.reserve(&next, 15_000));
        assert_eq!(recent.0.lock().unwrap().len(), 1);
    }

    #[test]
    fn direct_signal_rejects_bad_and_oversized_envelopes() {
        let a = DaemonConfig::for_tests();
        let b = DaemonConfig::for_tests();
        assert!(Offer::open(&b, b"{}", 1).is_none());
        assert!(Offer::open(&b, &vec![0; MAX_BYTES + 1], 1).is_none());
        assert!(
            Offer::new(&a, "target", &"x".repeat(MAX_BYTES), IcePhase::Host, 1)
                .seal(&a, &b.relay_public_key)
                .is_none()
        );
    }
}
