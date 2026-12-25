//! The person's contacts between the person's machines. Each machine keeps a full copy and asks the others for what
//! changed after the last change it has read there; what it read and how far are stored together. A machine tells the
//! others when its own contacts changed, and asks every other one when it starts, when its connection is back, and
//! now and then. No window has to be open. Slices and leased workers take no part.
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::task::JoinSet;

use crate::durable_state::person_contacts::{ContactChange, ReadUpTo};
use crate::error::DaemonError;
use crate::person_contacts::{sha256_of, vcard};
use crate::transport::relay_peer::{
    PeerContacts, RelayPeerRequest, RelayPeerResponse, RemoteFileBytes,
};

use super::KernelRuntimeState;

pub const PEER_TIMEOUT: Duration = Duration::from_secs(30);
/// Changes come in bursts, as from an import; one message tells them all.
pub const BURST: Duration = Duration::from_millis(300);
/// How long until everyone is asked again after somebody did not answer; twice as long each time.
pub const RETRY: Duration = Duration::from_secs(60);
/// Everyone is asked at least this often, should a message have been lost.
pub const ASK_AGAIN: Duration = Duration::from_secs(30 * 60);
/// So many machines are asked at once.
pub const AT_ONCE: usize = 4;
/// The length of the contacts in one answer.
pub const PAGE: usize = 1024 * 1024;

#[derive(Default)]
pub struct ContactSyncLive {
    pub asked: Mutex<Asked>,
    pub wake: tokio::sync::Notify,
    #[cfg(any(test, feature = "test-support"))]
    pub test_peers: Mutex<Vec<String>>,
    #[cfg(any(test, feature = "test-support"))]
    pub test_retry: Mutex<Option<Duration>>,
}

/// What one round was.
pub struct Round {
    /// Every other machine was to be asked.
    pub everyone: bool,
    /// Everyone who was asked or told answered.
    pub answered: bool,
}

/// Whose contacts are to be read next.
#[derive(Default)]
pub struct Asked {
    pub everyone: bool,
    pub kernels: BTreeSet<String>,
}

impl KernelRuntimeState {
    /// Reads what changed on every other machine, and tells each to read from here.
    pub fn ask_everyone_for_contacts(&self) {
        self.asked_contacts().everyone = true;
        self.owned.contact_sync.wake.notify_one();
    }

    pub fn asked_contacts(&self) -> std::sync::MutexGuard<'_, Asked> {
        self.owned
            .contact_sync
            .asked
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Runs until shutdown.
    pub async fn run_contact_sync(self, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        self.ask_everyone_for_contacts();
        // Up to where the others were told of this machine's changes.
        let mut told = None;
        let mut wait = self.contact_retry();
        // When everyone is asked again. What comes in, such as a photo, wakes the loop for a round that asks nobody;
        // only a round that asked everyone moves this back.
        let mut everyone_at = tokio::time::Instant::now() + ASK_AGAIN;
        loop {
            let seen = self.person_contacts_change_sequence();
            let round = tokio::select! {
                _ = shutdown.wait_for(|stopped| *stopped) => return,
                round = self.sync_contacts(&mut told) => round,
            };
            let now = tokio::time::Instant::now();
            match round {
                Round {
                    everyone: true,
                    answered: true,
                } => {
                    everyone_at = now + ASK_AGAIN;
                    wait = self.contact_retry();
                }
                Round {
                    everyone: true,
                    answered: false,
                } => {
                    everyone_at = now + wait;
                    wait = (wait * 2).min(ASK_AGAIN);
                }
                Round {
                    everyone: false,
                    answered: false,
                } => {
                    everyone_at = everyone_at.min(now + wait);
                }
                Round {
                    everyone: false,
                    answered: true,
                } => {}
            }
            tokio::select! {
                _ = shutdown.wait_for(|stopped| *stopped) => return,
                () = self.owned.contact_sync.wake.notified() => {}
                () = self.wait_for_person_contacts_change_after(seen) => {}
                () = tokio::time::sleep_until(everyone_at) => self.asked_contacts().everyone = true,
            }
            tokio::time::sleep(BURST).await;
        }
    }

    pub fn contact_retry(&self) -> Duration {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(retry) = *self.owned.contact_sync.test_retry.lock().unwrap() {
            return retry;
        }
        RETRY
    }

    /// One round: reads from who is to be read, and tells the others of this machine's changes.
    pub async fn sync_contacts(&self, told: &mut Option<u64>) -> Round {
        let Asked { everyone, kernels } = std::mem::take(&mut *self.asked_contacts());
        let failed = Round {
            everyone,
            answered: false,
        };
        let Ok(before) = self.durable_state_store().person_contacts_here() else {
            return failed;
        };
        let changed_here = *told != Some(before.sequence);
        let peers = if everyone || changed_here {
            self.contact_peers().await
        } else {
            Vec::new()
        };
        let from = if everyone {
            peers.clone()
        } else {
            kernels.into_iter().collect()
        };
        let read = each(from, |kernel| {
            let state = self.clone();
            async move { state.read_contacts_from(&kernel).await }
        })
        .await;
        let mut answered = read.iter().all(Result::is_ok);
        let Ok(now) = self.durable_state_store().person_contacts_here() else {
            return failed;
        };
        if everyone || changed_here {
            let sequence = now.sequence;
            let noted = each(peers, |kernel| {
                let (state, now) = (self.clone(), now.clone());
                async move {
                    let told = RelayPeerRequest::ContactsChanged { now };
                    state.send_contacts_peer(&kernel, told).await.map(|_| ())
                }
            })
            .await;
            answered &= noted.iter().all(Result::is_ok);
            *told = Some(sequence);
        } else {
            // Whoever made a change tells everyone, so what was only read here is not told on.
            let read: u64 = read.into_iter().flatten().sum();
            if now.sequence == before.sequence + read {
                *told = Some(now.sequence);
            }
        }
        Round { everyone, answered }
    }

    pub async fn contact_peers(&self) -> Vec<String> {
        #[cfg(any(test, feature = "test-support"))]
        {
            let peers = self.owned.contact_sync.test_peers.lock().unwrap().clone();
            if !peers.is_empty() {
                return peers;
            }
        }
        self.other_home_kernels().await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_contact_retry(&self, retry: Duration) {
        *self.owned.contact_sync.test_retry.lock().unwrap() = Some(retry);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_test_contact_peers(&self, kernels: Vec<String>) {
        *self.owned.contact_sync.test_peers.lock().unwrap() = kernels;
    }

    pub async fn send_contacts_peer(
        &self,
        kernel: &str,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        let owner = self.file_peer_owner()?;
        self.peer_send(&owner, kernel, request, PEER_TIMEOUT).await
    }

    /// Takes in what changed on `kernel` since the last time. Answers how many contacts changed here.
    pub async fn read_contacts_from(&self, kernel: &str) -> Result<u64, DaemonError> {
        let mut changed = 0;
        loop {
            let after = self
                .durable_state_store()
                .person_contacts_read_from(kernel)?;
            let request = RelayPeerRequest::ReadContactChanges { after };
            let RelayPeerResponse::ContactChanges {
                contacts: PeerContacts(contacts),
                read,
                more,
            } = self.send_contacts_peer(kernel, request).await?
            else {
                return Err(unexpected());
            };
            let mut changes: Vec<_> = contacts.into_iter().map(ContactChange::Merge).collect();
            changes.push(ContactChange::ReadFrom {
                kernel: kernel.to_owned(),
                read,
            });
            changed += self
                .in_background(move |state| state.change_contact_records(|_| Ok(changes)))
                .await?;
            if !more {
                break;
            }
        }
        self.read_contact_photos_from(kernel).await?;
        Ok(changed)
    }

    /// Asks `kernel` for the photos that contacts here name and this machine does not hold.
    pub async fn read_contact_photos_from(&self, kernel: &str) -> Result<(), DaemonError> {
        let missing = self
            .in_background(|state| {
                let named = state.with_contact_records(|records| {
                    records
                        .values()
                        .filter(|record| !record.is_deleted())
                        .filter_map(|record| record.details().photo)
                        .collect::<BTreeSet<String>>()
                })?;
                Ok(state.person_assets().missing(&named))
            })
            .await?;
        let (mut came, mut answer) = (false, Ok(()));
        for sha256 in missing {
            match self.read_contact_photo_from(kernel, sha256).await {
                Ok(kept) => came |= kept,
                Err(error) => {
                    answer = Err(error);
                    break;
                }
            }
        }
        if came {
            // Windows read the photo now, and the phone's address book gets it. Also when the link broke at a later
            // one: nothing else would tell of those that came.
            self.contact_photos_came();
        }
        answer
    }

    /// Whether `kernel` had the photo and it is kept here now.
    pub async fn read_contact_photo_from(
        &self,
        kernel: &str,
        sha256: String,
    ) -> Result<bool, DaemonError> {
        let request = RelayPeerRequest::ReadContactPhoto {
            sha256: sha256.clone(),
        };
        let RelayPeerResponse::ContactPhoto { photo } =
            self.send_contacts_peer(kernel, request).await?
        else {
            return Err(unexpected());
        };
        let Some(photo) = photo.and_then(|photo| photo.decode()) else {
            return Ok(false);
        };
        if sha256_of(&photo) != sha256 || !vcard::is_photo(&photo) {
            return Ok(false);
        }
        let photo = photo.to_vec();
        self.in_background(move |state| {
            state
                .person_assets()
                .store_validated_batch(&[(sha256, photo)])
        })
        .await?;
        Ok(true)
    }

    /// Answers another machine of the same owner, which the relay's admission has checked.
    pub async fn serve_contacts_peer(
        &self,
        sender: &str,
        request: RelayPeerRequest,
    ) -> Result<RelayPeerResponse, DaemonError> {
        match request {
            RelayPeerRequest::ReadContactChanges { after } => {
                let page = self
                    .in_background(move |state| {
                        state
                            .durable_state_store()
                            .person_contacts_after(after.as_ref(), PAGE)
                    })
                    .await?;
                Ok(RelayPeerResponse::ContactChanges {
                    contacts: PeerContacts(page.records),
                    read: page.read,
                    more: page.more,
                })
            }
            RelayPeerRequest::ContactsChanged { now } => {
                let read = self
                    .durable_state_store()
                    .person_contacts_read_from(sender)?;
                if !has_read(read.as_ref(), &now) {
                    self.asked_contacts().kernels.insert(sender.to_owned());
                    self.owned.contact_sync.wake.notify_one();
                }
                Ok(RelayPeerResponse::ContactsChangeNoted)
            }
            RelayPeerRequest::ReadContactPhoto { sha256 } => {
                let photo = self
                    .in_background(move |state| {
                        let named = state.with_contact_records(|records| {
                            records
                                .values()
                                .any(|record| record.details().photo.as_ref() == Some(&sha256))
                        })?;
                        Ok(named.then(|| state.contact_photo(&sha256)).flatten())
                    })
                    .await?;
                Ok(RelayPeerResponse::ContactPhoto {
                    photo: photo.map(|photo| RemoteFileBytes::encode(&photo)),
                })
            }
            _ => Err(unexpected()),
        }
    }

    pub async fn in_background<T: Send + 'static>(
        &self,
        run: impl FnOnce(&Self) -> Result<T, DaemonError> + Send + 'static,
    ) -> Result<T, DaemonError> {
        let state = self.clone();
        tokio::task::spawn_blocking(move || run(&state))
            .await
            .unwrap_or_else(|_| Err(failed("the contacts could not be read")))
    }
}

pub fn has_read(read: Option<&ReadUpTo>, now: &ReadUpTo) -> bool {
    read.is_some_and(|read| read.store == now.store && read.sequence >= now.sequence)
}

/// Runs `make` for each kernel, a few at once, and waits for all.
pub async fn each<T, F>(
    kernels: Vec<String>,
    make: impl Fn(String) -> F,
) -> Vec<Result<T, DaemonError>>
where
    T: Send + 'static,
    F: std::future::Future<Output = Result<T, DaemonError>> + Send + 'static,
{
    let turns = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    let mut running = JoinSet::new();
    for kernel in kernels {
        let (turns, run) = (Arc::clone(&turns), make(kernel));
        running.spawn(async move {
            let _turn = turns.acquire_owned().await;
            run.await
        });
    }
    let mut results = Vec::new();
    while let Some(result) = running.join_next().await {
        results.push(result.unwrap_or_else(|_| Err(failed("a contact exchange stopped"))));
    }
    results
}

pub fn unexpected() -> DaemonError {
    failed("another machine answered a contacts request with something else")
}

pub fn failed(message: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "person_contacts.sync",
        message: message.to_owned(),
    }
}
