// Generated upper facade for split module `room_exec`.
pub use chariox_kernel_base::room_exec::*;

pub(crate) mod gateway_placement;
pub(crate) mod place_command;

pub(crate) use place_command::{destinations, offer_placement, run_on_kernel, Placement};
