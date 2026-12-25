pub mod agent;
pub mod capability;
pub mod phone;
pub mod service;
pub mod system;
pub mod workflow;

use super::MetaCommandDoc;

pub use agent::AGENT_SPAWN_USAGE;

const COMMAND_GROUPS: &[&[MetaCommandDoc]] = &[
    agent::COMMANDS,
    workflow::COMMANDS,
    capability::COMMANDS,
    phone::COMMANDS,
    service::COMMANDS,
    system::COMMANDS,
];

pub fn commands() -> impl Iterator<Item = &'static MetaCommandDoc> {
    COMMAND_GROUPS.iter().flat_map(|commands| commands.iter())
}
