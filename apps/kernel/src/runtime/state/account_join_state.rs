//! Row 1900: what the request to bring accounts together reads and notes in the kernel.
use super::*;
use crate::app::config_runtime::joined_accounts::AccountHoldings;
use crate::durable_state::joined_accounts::{AppInSeveral, JoinOrder, JoinState};
use std::collections::BTreeMap;
use std::path::PathBuf;

impl KernelRuntimeState {
    /// What every account has here, the signed-in one included, the Apps several of them
    /// use, and the latest join.
    pub(crate) async fn account_join_status(
        &self,
    ) -> Result<(Vec<AccountHoldings>, Vec<AppInSeveral>, Option<JoinOrder>), DaemonError> {
        self.with_authorized_app_side_effect(|app| {
            let holdings = app.account_holdings()?;
            let apps = app.apps_in_several_accounts(&holdings)?;
            Ok((holdings, apps, app.latest_account_join()?))
        })
        .await
    }

    pub(crate) async fn check_account_join(
        &self,
        accounts: &[String],
        apps: &BTreeMap<String, String>,
    ) -> Result<(), DaemonError> {
        self.with_authorized_app_side_effect(|app| {
            app.check_account_join(accounts, apps).map(|_| ())
        })
        .await
    }

    /// `person` is who was signed in when the approvals were given.
    pub(crate) async fn note_account_join(
        &self,
        person: &str,
        accounts: &[String],
        apps: &BTreeMap<String, String>,
        copy: PathBuf,
    ) -> Result<JoinOrder, DaemonError> {
        self.with_authorized_app_side_effect(|app| {
            app.note_account_join(person, accounts, apps, copy)
        })
        .await
    }

    /// The restart was refused, so the order must not wait for some later start.
    pub(crate) fn withdraw_account_join(
        &self,
        order: &JoinOrder,
        reason: &str,
    ) -> Result<(), DaemonError> {
        self.owned.durable_state_store.settle_join(
            order.id,
            (JoinState::Ordered, JoinState::Failed),
            Some(format!("Chariox could not restart: {reason}")),
        )?;
        // Made a moment ago for this order alone.
        let _ = std::fs::remove_dir_all(&order.copy_dir);
        Ok(())
    }
}
