//! Local 1085 (row 1900): one person's accounts on this kernel become one. Every account
//! that takes part approves once on Cloud's own page; then the kernel restarts and hands
//! everything over in one step.
use super::*;

/// For the kernel's owner and the owner's agents. Agents look and prepare; the approvals
/// are given by the person, in the browser.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum AccountJoinRequest {
    /// What each account has on this kernel. Changes nothing and asks nobody.
    Look {},
    /// Asks Cloud for a code with which the person approves `account`.
    Approve { account: String },
    /// Asks Cloud whether the open codes were approved.
    Check {},
    /// Copies the databases, notes the order and restarts the kernel, which carries it out.
    /// Needs a fresh approval of the signed-in account and of each account named here.
    Join {
        accounts: Vec<String>,
        /// App id to the account whose copy goes on, for each App in `apps_in_several` that
        /// two of the accounts in this join have.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        apps: std::collections::BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountJoinView {
    /// The signed-in account, which receives everything; absent while nobody is signed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<AccountJoinLine>,
    /// Accounts whose things are stored here and not shown.
    pub others: Vec<AccountJoinLine>,
    /// Apps in which more than one account has something stored: the person says whose goes on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps_in_several: Vec<AccountJoinApp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<AccountJoinOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountJoinApp {
    pub app: String,
    pub name: String,
    pub accounts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountJoinLine {
    pub account: String,
    pub rooms: u64,
    pub agents: u64,
    pub texts: u64,
    pub apps: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_used_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_ms: Option<u64>,
    /// Of the signed-in account, and of another one once it has approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    pub approval: AccountApproval,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AccountApproval {
    None,
    Waiting {
        user_code: String,
        verification_url: String,
        until_ms: u64,
    },
    Approved {
        until_ms: u64,
    },
    /// Denied, expired, or approved by another account.
    Refused {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountJoinState {
    /// The next start carries it out.
    Ordered,
    /// Handed over; the searchable history follows at a start.
    Moved,
    Done,
    /// Nothing was changed.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountJoinOutcome {
    pub state: AccountJoinState,
    pub accounts: Vec<String>,
    /// Why nothing was changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Installations of Apps that two accounts had: kept with their data, not running.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps_put_aside: Vec<String>,
    /// Unsent drafts and Desks beyond what one account can have. They are in the copy only.
    #[serde(default, skip_serializing_if = "nothing_left_out")]
    pub left_out: u64,
}

fn nothing_left_out(count: &u64) -> bool {
    *count == 0
}
