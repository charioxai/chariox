//! The owner's record of a redirect the kernel follows for an App: one kernel
//! entry per leg on the installation's App log, naming where the leg went and
//! whether the account's `Authorization` was sent there. Both entries are kept
//! before the redirected leg is sent; a redirect that cannot be recorded is not
//! followed.
use super::{policy::ApprovedTarget, HttpError, Result};
use crate::durable_state::DurableKernelStateStore;
use serde_json::{Map, Value};
use std::sync::Arc;

/// One leg of a followed redirect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RedirectLeg {
    leg: u8,
    method: String,
    /// Origin and path. The query is left out: a redirect to a signed URL
    /// carries its token there. The account's value is removed: the path of
    /// the second leg comes from a server that was sent it.
    destination: String,
    authorization_sent: bool,
}

impl RedirectLeg {
    /// The call's own leg and the one its redirect asks for.
    pub(super) fn pair(first: &ApprovedTarget, next: &ApprovedTarget) -> [Self; 2] {
        [Self::of(1, first), Self::of(2, next)]
    }

    fn of(leg: u8, target: &ApprovedTarget) -> Self {
        let url = target.url();
        let destination = format!("{}{}", url.origin().ascii_serialization(), url.path());
        Self {
            leg,
            method: target.method().as_str().to_owned(),
            destination: match target.authorization() {
                Some(value) => super::transport::scrub::boundary(value).scrub(&destination),
                None => destination,
            },
            authorization_sent: target.sent_authorization().is_some(),
        }
    }

    fn entry(&self) -> (String, Map<String, Value>) {
        let sent = if self.authorization_sent {
            "the account's Authorization was sent"
        } else {
            "no Authorization was sent"
        };
        let message = format!(
            "HTTP redirect, leg {} of 2: {} {}; {sent}.",
            self.leg, self.method, self.destination
        );
        let mut fields = Map::new();
        fields.insert("http_redirect_leg".into(), self.leg.into());
        fields.insert("method".into(), self.method.clone().into());
        fields.insert("destination".into(), self.destination.clone().into());
        fields.insert("authorization_sent".into(), self.authorization_sent.into());
        (message, fields)
    }
}

/// Keeps a followed redirect's legs; the installation's App log in production.
pub(super) type RedirectLog =
    Arc<dyn Fn(&[RedirectLeg; 2]) -> std::result::Result<(), &'static str> + Send + Sync>;

/// The installation's App log, as kernel entries.
pub(super) fn app_log(
    store: DurableKernelStateStore,
    owner: String,
    installation: String,
) -> RedirectLog {
    Arc::new(move |legs| {
        store.append_app_kernel_entries(
            &owner,
            &installation,
            "info",
            legs.iter().map(RedirectLeg::entry).collect(),
        )
    })
}

/// Puts both legs on record, off the async runtime: the store write blocks.
pub(super) async fn record(log: &RedirectLog, legs: [RedirectLeg; 2]) -> Result<()> {
    let log = log.clone();
    tokio::task::spawn_blocking(move || log(&legs))
        .await
        .map_err(|_| HttpError::RedirectUnrecorded)?
        .map_err(|_| HttpError::RedirectUnrecorded)
}

#[cfg(test)]
mod tests;
