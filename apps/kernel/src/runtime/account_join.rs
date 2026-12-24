//! Row 1900: the request that brings one person's accounts on this kernel together.
//! The proof that an account belongs to the person is an approval in Cloud, given there
//! while signed in with that account. It is bound to this kernel's identity and key,
//! links nothing, and Cloud's address is always the one of the present sign-in: a request
//! cannot name a server of its own. Codes stay in this memory and are never answered.
use crate::app::config_runtime::joined_accounts::{copy_before_join, AccountHoldings};
use crate::config::{DaemonConfig, PersistedCloudRelayProfile};
use crate::durable_state::joined_accounts::{JoinOrder, JoinState};
use crate::error::DaemonError;
use crate::local::{
    AccountApproval, AccountJoinApp, AccountJoinLine, AccountJoinOutcome, AccountJoinRequest,
    AccountJoinState, AccountJoinView, LocalDaemonResponse,
};
use crate::runtime::cloud_api_client::{post_cloud_json, CloudDeviceStartResponse};
use crate::runtime::cloud_relay_login_executor::{
    kernel_device_enrollment_body, poll_failure_may_pass,
};
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::KernelRuntimeState;
use crate::session::unix_epoch_ms;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

/// An approval counts for this long, and for one join.
const VALID_MS: u64 = 10 * 60 * 1000;

const EXPIRED: &str = "The code has expired. Ask for a new one.";
const DENIED: &str = "This was denied in the browser.";
const OTHER_ACCOUNT: &str =
    "The code was approved with a different account. Sign in with this account in the browser, then approve a new code.";
const OTHER_KERNEL: &str = "The approval does not belong to this device.";

fn refused(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "accounts.join",
        message: message.into(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Approval {
    Waiting {
        device_code: String,
        user_code: String,
        verification_url: String,
        since_ms: u64,
    },
    Given {
        email: String,
        since_ms: u64,
    },
    Refused(&'static str),
}

/// A clock that was set back does not make an approval last longer.
fn still_counts(since_ms: u64, now_ms: u64) -> bool {
    now_ms >= since_ms && now_ms - since_ms < VALID_MS
}

/// The approvals of one sign-in. They live in memory only: a restart ends them.
#[derive(Debug, Default)]
struct Approvals {
    /// Who was signed in, and where, when they were asked for.
    sign_in: Option<(String, String)>,
    by_account: BTreeMap<String, Approval>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct AccountApprovals(Arc<Mutex<Approvals>>);

impl AccountApprovals {
    /// The approvals for the present sign-in; those of an earlier one are gone.
    fn of(&self, profile: &PersistedCloudRelayProfile) -> MutexGuard<'_, Approvals> {
        let mut approvals = self.0.lock().unwrap_or_else(|held| held.into_inner());
        let sign_in = Some((profile.api_url.clone(), profile.user_id.clone()));
        if approvals.sign_in != sign_in {
            *approvals = Approvals {
                sign_in,
                by_account: BTreeMap::new(),
            };
        }
        approvals
    }
}

impl Approvals {
    fn given(&self, account: &str, now_ms: u64) -> bool {
        matches!(self.by_account.get(account), Some(Approval::Given { since_ms, .. }) if still_counts(*since_ms, now_ms))
    }

    fn shown(&self, account: &str, now_ms: u64) -> (Option<String>, AccountApproval) {
        let expired = || AccountApproval::Refused {
            reason: EXPIRED.into(),
        };
        match self.by_account.get(account) {
            None => (None, AccountApproval::None),
            Some(Approval::Refused(reason)) => (
                None,
                AccountApproval::Refused {
                    reason: (*reason).into(),
                },
            ),
            Some(Approval::Waiting { since_ms, .. } | Approval::Given { since_ms, .. })
                if !still_counts(*since_ms, now_ms) =>
            {
                (None, expired())
            }
            Some(Approval::Waiting {
                user_code,
                verification_url,
                since_ms,
                ..
            }) => (
                None,
                AccountApproval::Waiting {
                    user_code: user_code.clone(),
                    verification_url: verification_url.clone(),
                    until_ms: since_ms + VALID_MS,
                },
            ),
            Some(Approval::Given { email, since_ms }) => (
                Some(email.clone()),
                AccountApproval::Approved {
                    until_ms: since_ms + VALID_MS,
                },
            ),
        }
    }
}

/// Cloud's answer to a code of this kind. It carries no credential.
#[derive(Debug, Deserialize)]
struct ConfirmationPoll {
    status: String,
    confirmation: Option<Confirmation>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Confirmation {
    user_id: String,
    email: String,
    kernel_id: String,
    machine_id: String,
    public_key_thumbprint: String,
}

/// What an answer means for `account`; `None` while the person has not decided.
fn judge(
    config: &DaemonConfig,
    account: &str,
    answer: ConfirmationPoll,
    now_ms: u64,
) -> Option<Approval> {
    let confirmation = match (answer.status.as_str(), answer.confirmation) {
        ("authorization_pending", _) => return None,
        ("access_denied", _) => return Some(Approval::Refused(DENIED)),
        ("confirmed", Some(confirmation)) => confirmation,
        // `approved` would be a sign-in, which is not what was asked for.
        _ => return Some(Approval::Refused(EXPIRED)),
    };
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    if confirmation.kernel_id != config.daemon_id
        || confirmation.machine_id != config.host_machine_id
        || confirmation.public_key_thumbprint != key
    {
        return Some(Approval::Refused(OTHER_KERNEL));
    }
    if confirmation.user_id != account {
        return Some(Approval::Refused(OTHER_ACCOUNT));
    }
    Some(Approval::Given {
        email: confirmation.email,
        since_ms: now_ms,
    })
}

fn signed_in(config: &DaemonConfig) -> Result<PersistedCloudRelayProfile, DaemonError> {
    config
        .cloud_relay
        .clone()
        .filter(|profile| {
            let person = profile.user_id.trim();
            !person.is_empty()
                && person != crate::session::DEFAULT_LOCAL_USER_ID
                && !profile.kernel_unlinked
                && !profile.kernel_removal_pending
        })
        .ok_or_else(|| refused("Sign in first. Everything is brought to the account you use now."))
}

/// The caller was admitted by `ensure_kernel_restart_allowed`.
pub(crate) async fn execute(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    approvals: &AccountApprovals,
    requester: String,
    request: AccountJoinRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let config = config_projection.snapshot();
    match request {
        AccountJoinRequest::Look {} => {}
        AccountJoinRequest::Approve { account } => {
            let profile = signed_in(&config)?;
            ask(runtime_state, &config, &profile, approvals, account).await?;
        }
        AccountJoinRequest::Check {} => check(&config, &signed_in(&config)?, approvals).await,
        AccountJoinRequest::Join { accounts, apps } => {
            let profile = signed_in(&config)?;
            let order = order(
                runtime_state,
                &config,
                &profile,
                approvals,
                &accounts,
                &apps,
            )
            .await?;
            // Answered as it stands before the restart, which ends this program.
            let view = view(runtime_state, &config, approvals).await?;
            if let Err(reason) = crate::hot_reload::request_restart(requester).await {
                runtime_state.withdraw_account_join(&order, &reason)?;
                return Err(crate::runtime::state::restart_refused(&reason));
            }
            // Used up by this one join. After a refused restart they still count.
            approvals.of(&profile).by_account.clear();
            return Ok(LocalDaemonResponse::AccountJoin { view });
        }
    }
    let view = view(runtime_state, &config, approvals).await?;
    Ok(LocalDaemonResponse::AccountJoin { view })
}

/// Names this kernel as a sign-in does; the kind makes it a question that links nothing.
fn confirmation_request(config: &DaemonConfig) -> serde_json::Value {
    let mut body = kernel_device_enrollment_body(config);
    body["enrollmentKind"] = "CONFIRM".into();
    body
}

async fn ask(
    runtime_state: &KernelRuntimeState,
    config: &DaemonConfig,
    profile: &PersistedCloudRelayProfile,
    approvals: &AccountApprovals,
    account: String,
) -> Result<(), DaemonError> {
    let (holdings, _, _) = runtime_state.account_join_status().await?;
    if account != profile.user_id && !holdings.iter().any(|known| known.account == account) {
        return Err(refused("This account has nothing on this device."));
    }
    let since_ms = unix_epoch_ms();
    let code: CloudDeviceStartResponse = post_cloud_json(
        profile.api_url.clone(),
        "/auth/device/start",
        confirmation_request(config),
    )
    .await
    .map_err(|error| {
        // An older Cloud does not know this kind of code.
        if error.to_string().contains("failed with 400") {
            refused("Chariox Cloud cannot approve this yet. Nothing was changed.")
        } else {
            error
        }
    })?;
    approvals.of(profile).by_account.insert(
        account,
        Approval::Waiting {
            device_code: code.device_code,
            user_code: code.user_code,
            verification_url: code.verification_url,
            since_ms,
        },
    );
    Ok(())
}

/// Asks Cloud about every open code. A failure that may pass leaves the code open.
async fn check(
    config: &DaemonConfig,
    profile: &PersistedCloudRelayProfile,
    approvals: &AccountApprovals,
) {
    let now_ms = unix_epoch_ms();
    let open = approvals
        .of(profile)
        .by_account
        .iter()
        .filter_map(|(account, approval)| match approval {
            Approval::Waiting {
                device_code,
                since_ms,
                ..
            } if still_counts(*since_ms, now_ms) => Some((account.clone(), device_code.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    let answers = futures_util::future::join_all(open.into_iter().map(|(account, code)| async {
        let body = serde_json::json!({"deviceCode": code, "supportsAccessDenied": true});
        let answer =
            post_cloud_json::<ConfirmationPoll>(profile.api_url.clone(), "/auth/device/poll", body)
                .await;
        (account, code, answer)
    }))
    .await;
    for (account, code, answer) in answers {
        let verdict = match answer {
            Ok(answer) => judge(config, &account, answer, unix_epoch_ms()),
            Err(error) if poll_failure_may_pass(&error) => None,
            Err(_) => Some(Approval::Refused(EXPIRED)),
        };
        let Some(verdict) = verdict else { continue };
        let mut kept = approvals.of(profile);
        // A code that was replaced meanwhile decides nothing.
        if matches!(kept.by_account.get(&account), Some(Approval::Waiting { device_code, .. }) if *device_code == code)
        {
            kept.by_account.insert(account, verdict);
        }
    }
}

async fn order(
    runtime_state: &KernelRuntimeState,
    config: &DaemonConfig,
    profile: &PersistedCloudRelayProfile,
    approvals: &AccountApprovals,
    accounts: &[String],
    apps: &BTreeMap<String, String>,
) -> Result<JoinOrder, DaemonError> {
    let now_ms = unix_epoch_ms();
    let missing = {
        let approvals = approvals.of(profile);
        accounts
            .iter()
            .chain([&profile.user_id])
            .filter(|account| !approvals.given(account, now_ms))
            .count()
    };
    if missing > 0 {
        return Err(refused(format!(
            "Every account approves once, the one you use now too. {missing} still missing or expired."
        )));
    }
    runtime_state.check_account_join(accounts, apps).await?;
    // Outside the kernel's lock: copying a large database takes a while.
    let source = config.clone();
    let copy = tokio::task::spawn_blocking(move || copy_before_join(&source))
        .await
        .map_err(|error| refused(format!("No copy was made: {error}")))??;
    runtime_state
        .note_account_join(&profile.user_id, accounts, apps, copy)
        .await
}

async fn view(
    runtime_state: &KernelRuntimeState,
    config: &DaemonConfig,
    approvals: &AccountApprovals,
) -> Result<AccountJoinView, DaemonError> {
    let (holdings, apps, last) = runtime_state.account_join_status().await?;
    let now_ms = unix_epoch_ms();
    let profile = signed_in(config).ok();
    let mut current = profile.as_ref().map(|profile| AccountHoldings {
        account: profile.user_id.clone(),
        ..AccountHoldings::default()
    });
    let mut others = Vec::new();
    for account in holdings {
        match current.as_mut() {
            Some(own) if own.account == account.account => *own = account,
            _ => others.push(account),
        }
    }
    let kept = profile.as_ref().map(|profile| approvals.of(profile));
    let line = |holdings: AccountHoldings| {
        let (email, approval) = kept
            .as_ref()
            .map_or((None, AccountApproval::None), |approvals| {
                approvals.shown(&holdings.account, now_ms)
            });
        AccountJoinLine {
            rooms: holdings.rooms,
            agents: holdings.agents,
            texts: holdings.stored.texts,
            apps: holdings.stored.apps,
            first_used_ms: holdings.first_used_ms,
            last_used_ms: holdings.last_used_ms,
            account: holdings.account,
            email,
            approval,
        }
    };
    let current = current.map(|own| {
        let mut own = line(own);
        own.email = profile.as_ref().map(|profile| profile.email.clone());
        own
    });
    Ok(AccountJoinView {
        current,
        others: others.into_iter().map(line).collect(),
        apps_in_several: apps
            .into_iter()
            .map(|one| AccountJoinApp {
                app: one.app,
                name: one.name,
                accounts: one.accounts,
            })
            .collect(),
        last: last.map(|order| AccountJoinOutcome {
            state: match order.state {
                JoinState::Ordered => AccountJoinState::Ordered,
                JoinState::Moved => AccountJoinState::Moved,
                JoinState::Done => AccountJoinState::Done,
                JoinState::Failed => AccountJoinState::Failed,
            },
            accounts: order.accounts,
            reason: order.reason,
            apps_put_aside: order.apps_put_aside,
            left_out: order.left_out,
        }),
    })
}

#[cfg(test)]
mod tests;
