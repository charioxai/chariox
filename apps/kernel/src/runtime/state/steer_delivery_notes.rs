//! What a person reads directly after a queued message when nobody can say whether the agent has
//! it. Every sentence stands here and nowhere else: the page only draws notices it knows, and its
//! test reads this file.

/// The agent's program took the message and did not answer in time.
pub(super) const NOT_CONFIRMED_IN_TIME: &str = "The agent did not confirm this message in time. It may still have it. Send it again if the agent does not answer it.";

/// The turn was stopped, or ended otherwise, before the agent's program answered.
pub(super) const TURN_ENDED_FIRST: &str = "The turn ended before the agent confirmed this message. It may not have reached the agent. Send it again if you still need it.";

/// Chariox itself stopped inside the write.
pub(super) const CHARIOX_STOPPED: &str = "Chariox stopped while this message was being sent. It may not have reached the agent. Send it again if the agent does not answer it.";
